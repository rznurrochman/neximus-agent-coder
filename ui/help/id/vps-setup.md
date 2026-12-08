# Setup VPS

**Setup VPS** menyiapkan server yang baru diinstal dari template: hardening dasar, web stack, Docker host, atau dev /
agent box. Template bisa dijalankan langsung lewat SSH langkah demi langkah, atau diekspor sebagai script bash, file
cloud-init, atau playbook Ansible. Fitur ini ada di menu **SSH**: tab **Setup VPS** yang disematkan, atau tombol
**Setup VPS** di kartu server.

> **Coba dulu di VPS sekali pakai.** Perintah-perintahnya sudah dicek, tapi belum dijalankan di setiap distro dan versi.
> Lakukan run pertama di server yang boleh diinstal ulang, sebelum dipakai di server penting.

## Sistem yang didukung

- **Ubuntu / Debian** (apt, ufw)
- **AlmaLinux / Rocky / RHEL / CentOS Stream** (dnf, firewalld, SELinux, EPEL kalau paketnya butuh)
- **Arch / CachyOS** (pacman)

Distro dibaca dari `/etc/os-release` lewat SSH. Sistem lain (Fedora, Alpine, versi yang terlalu lama) mendapat pesan
yang jelas. Untuk ekspor, keluarga distro bisa dipilih manual.

## 1. Pilih server

1. Buka **SSH**, lalu klik tab **Setup VPS** (atau **Setup VPS** di kartu server).
2. Di **1. Server**, pilih **server tersimpan**, atau isi server baru: **Host (IP or name)**, **Port**, **User** (biasanya
   `root` di VPS baru), dan **Password** atau **Private key**.
3. Klik **Detect distro**. Saat pertama kali, konfirmasi host key server.
   *Yang terlihat:* nama distro dan versinya di samping tombol.
   *Kalau gagal:* cek IP, port, dan password. Coba `ssh root@IP` di Konsole untuk melihat pesan error dari server.

## 2. Pilih template

Di **2. Templates**, centang satu atau beberapa, lalu isi form masing-masing:

| Template | Isinya |
|---|---|
| **Basic hardening** | update, user sudo baru dengan SSH key Anda, SSH hanya dengan key (tanpa login root dan password), port SSH baru (opsional), firewall, fail2ban, update keamanan otomatis, swap, zona waktu, hostname |
| **Web stack** | Nginx + Certbot atau Caddy, satu baris per situs (domain, runtime PHP-FPM / Node dengan PM2 / Python, port), Let's Encrypt, MySQL/MariaDB, PostgreSQL, Redis |
| **Docker host** | Docker Engine + compose dari repo resmi, user Anda masuk grup `docker`, Portainer / Traefik (opsional), file compose untuk di-deploy |
| **Dev / agent box** | git, build tools, Node.js LTS, CLI agent (Claude Code, Codex, Gemini, OpenCode), tmux |

Template bisa digabung: langkah yang sama hanya dijalankan sekali, dan penguncian SSH dari hardening selalu paling akhir.
Password yang dibuat otomatis (database, user baru) dienkripsi dan tidak pernah muncul di log.

## 3. Cek perintahnya dulu

Klik **Preview the commands** (**Dry run**). Semua perintah tampil persis seperti yang akan dijalankan, dengan password
ditampilkan sebagai `••••••••`. Ditampilkan juga port yang akan dibuka, peringatan, dan langkah yang tidak berlaku untuk
distro ini.

## 4. Jalankan langsung

1. Klik **Run live over SSH**.
2. Setiap langkah berjalan di terminal di bawah daftar langkah. Statusnya ✓ selesai, ↷ dilewati (sudah pernah), ✗ gagal,
   atau sedang berjalan.
3. Kalau sebuah langkah gagal, baca output-nya, lalu pilih **Retry**, **Skip step**, atau **Roll back** untuk langkah itu.
   Ada juga **Pause**, **Stop**, dan **Reconnect**. Saat `sudo` meminta password, **Copy sudo password** menyalinnya
   ke clipboard.
4. Menutup Neximus tidak menghilangkan run: **Runs → Resume** melanjutkan dari langkah terakhir.

### Pengaman sebelum penguncian

Sebelum login root dan password dimatikan, atau port SSH diganti, Neximus membuka koneksi **baru** dengan user baru,
key, dan port baru, lalu mengecek bahwa user itu bisa memakai sudo. Penguncian hanya dijalankan kalau tes itu berhasil.
`sshd_config` di-backup, dicek dengan `sshd -t`, dan dikembalikan kalau cek gagal. Jadi Anda tidak bisa terkunci di luar.

## 5. Setelah run selesai

- Server tersimpan (atau diperbarui) di menu **SSH** dengan user, port, dan key baru. Server itu juga muncul di Files,
  SSH Keys, Docker, Sites / Proxy, dan Monitor.
- **Setup report** berisi langkah yang berhasil, gagal, atau dilewati; kredensial (klik **Reveal** atau **Copy**);
  perintah rollback; port yang terbuka; dan perintah login yang baru. Simpan dengan **Export Markdown...**.

## Ekspor tanpa menjalankan

**Export...** menulis rencana sebagai:

- **bash**: satu script idempoten (`set -euo pipefail`, mendeteksi distro). Secret diambil dari variabel `NX_*`, atau
  dibuat otomatis ke `/root/neximus-credentials`.
- **cloud-init**: tempel sebagai "user data" saat membuat VPS di provider.
- **Ansible**: playbook plus `inventory.ini`. Secret ditanyakan saat dijalankan.

Password baru ditulis sebagai teks biasa kalau opsi itu dicentang di dialog ekspor.

## Template sendiri

Di **Templates**, **duplikat** template bawaan lalu edit:

- nama, deskripsi, dan variabelnya;
- langkah-langkahnya: **Add step**, ubah urutan, dan untuk tiap langkah atur perintah, cek "sudah pernah", dan rollback
  per keluarga distro, plus syarat dan port yang dibuka.

Template disimpan di Neximus, dan bisa dibagikan lewat **Export** / **Import JSON...** atau **Import from clipboard**.

## Kalau ada masalah

- **"distro not detected"**: server bukan Debian/Ubuntu, turunan RHEL, atau Arch, atau `/etc/os-release` tidak ada.
  Pakai ekspor, dengan keluarga distro dipilih manual.
- **Langkah instal paket gagal**: jalankan `apt update` / `dnf makecache` di terminal langkah itu, lalu **Retry**.
- **Let's Encrypt gagal**: domain harus sudah mengarah ke IP server (A record), dan port 80/443 harus terbuka.
- **Tetap terkunci** (misalnya karena firewall dari provider): pakai web console provider, lalu kembalikan
  `/etc/ssh/sshd_config` dari backup yang disebut di laporan.

Terkait: [Tutorial SSH](action:help.open:tutorial:ssh) · [Firewall, Proxy dan Sites](action:help.open:tutorial:network) ·
[Container](action:help.open:tutorial:containers) · [Buka SSH](action:nav.ssh)
