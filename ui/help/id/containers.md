# Container: Docker dan Podman

Kelola container, image, dan volume, lengkap dengan terminal, log, dan editor file, di komputer ini atau di server lewat SSH.

## Dua menu, satu alat

Menu **Docker** dan **Podman** tampil dan bekerja sama. Keduanya berbicara dengan API engine (Podman punya API yang
kompatibel dengan Docker). Setiap menu punya lima tab:

| Tab | Fungsinya |
|---|---|
| **Containers** | Semua container dengan status, image, port, dan proyek compose-nya. Start, stop, restart, pause, inspect, hapus, **+ Run container** |
| **Images** | Tag, ukuran, umur, container mana yang memakainya. **Pull**, **Run**, **Delete**, **Remove dangling** |
| **Volumes** | Penyimpanan, pemakai, ukuran. **+ Create volume**, **Files**, **Backup**, **Restore**, **Clone**, **Details**, **Delete**, **Remove unused**, dan kartu pemakaian disk |
| **Terminal** | Shell di dalam container yang berjalan, dan aliran log, sebagai tab |
| **Files** | Sistem file sebuah container atau volume, dengan editor |

Di bagian atas, pemilih host menentukan **di mana engine berjalan**: **This machine**, atau salah satu server SSH yang
disimpan.

[Buka Docker](action:nav.docker) · [Buka Podman](action:nav.podman)

## Menyiapkan Docker di komputer ini

Langkah ini hanya perlu kalau Anda ingin memakai Docker di komputer ini. Untuk server, lihat *Docker atau Podman di
server* di bawah.

### 1. Pasang Docker

[Periksa Docker](action:help.open:dep:docker) menampilkan perintah yang tepat untuk distribusi Anda. Biasanya:

```bash
# Arch, CachyOS, Manjaro
sudo pacman -S docker

# Debian, Ubuntu, Mint, Pop!_OS (paket dari distribusi)
sudo apt install docker.io

# Fedora (paket dari distribusi)
sudo dnf install moby-engine

# openSUSE
sudo zypper install docker
```

Anda juga bisa memakai paket resmi Docker (`docker-ce`) dari https://docs.docker.com/engine/install/. Pakai salah
satu saja, jangan keduanya.

### 2. Jalankan layanannya

```bash
sudo systemctl enable --now docker
```

*Yang terlihat:* `systemctl status docker` menulis *active (running)*.
[Periksa layanan Docker](action:help.open:dep:docker-service).

### 3. Izinkan user Anda memakai Docker

```bash
sudo groupadd -f docker
sudo usermod -aG docker $USER
```

Lalu **log out dan log in lagi** (atau restart) supaya grup baru berlaku. Untuk langsung memakainya di satu terminal
saja, jalankan `newgrp docker`. Neximus harus dijalankan dari sesi yang sudah punya grup itu, jadi jalankan ulang
Neximus setelah Anda log in lagi. [Periksa grup docker](action:help.open:dep:docker-group).

> Menjadi anggota grup `docker` sama dengan punya akses root di komputer ini. Kalau Anda tidak menginginkannya,
> lewati langkah ini: Neximus lalu menjangkau socket lewat sudo dan meminta kata sandi Anda (lihat di bawah).

### 4. Hubungkan

1. Buka menu **Docker**.
2. Biarkan **This machine** di pemilih host lalu klik **Connect**.
   *Yang terlihat:* *Connected to Docker on This machine* dan container-container Anda.

*Kalau gagal:*
- *Docker is not running on this machine. Start it (sudo systemctl start docker) and connect again.*: lakukan
  langkah 2.
- *permission denied* pada `/var/run/docker.sock`: user Anda belum masuk grup `docker`, atau Anda belum log in lagi
  setelah langkah 3. Periksa dengan `id -nG`: daftarnya harus memuat `docker`. Sementara itu, Neximus menawarkan
  untuk menjangkau socket lewat sudo: ketik kata sandi sudo saat diminta. Cara ini butuh `socat`, `python3` atau
  `nc` di komputer ini.
- Docker rootless ditemukan sendiri (socket-nya di `$XDG_RUNTIME_DIR/docker.sock`).

## Menyiapkan Podman di komputer ini

### 1. Pasang Podman

[Periksa Podman](action:help.open:dep:podman). Biasanya:

```bash
# Arch, CachyOS, Manjaro
sudo pacman -S podman

# Debian, Ubuntu, Mint, Pop!_OS
sudo apt install podman

# Fedora (sering sudah terpasang)
sudo dnf install podman

# openSUSE
sudo zypper install podman
```

### 2. Aktifkan socket API

Neximus berbicara dengan socket API Podman, bukan dengan perintah `podman`. Untuk container milik Anda sendiri
(rootless):

```bash
systemctl --user enable --now podman.socket
```

*Yang terlihat:* socket di `$XDG_RUNTIME_DIR/podman/podman.sock` (biasanya `/run/user/1000/podman/podman.sock`).

Untuk Podman rootful (container dijalankan oleh root):

```bash
sudo systemctl enable --now podman.socket
```

Neximus mencoba socket rootless Anda dulu, lalu socket rootful (`/run/podman/podman.sock`) lewat sudo.

### 3. Hubungkan

1. Buka menu **Podman**.
2. Biarkan **This machine** lalu klik **Connect**.
   *Yang terlihat:* *Connected to Podman on This machine*.

*Kalau gagal:* *Podman's API socket is not enabled on this machine.*: lakukan langkah 2 lalu hubungkan lagi.

## Docker atau Podman di server

1. Simpan servernya di menu **SSH** ([Tutorial SSH](action:help.open:tutorial:ssh)). Kunci atau ssh-agent paling
   cocok.
2. Di server, pasang Docker atau Podman seperti di atas.
3. Di server, izinkan user SSH memakainya:
   - Docker: `sudo usermod -aG docker <user>`, lalu log in lagi;
   - Podman rootless: `systemctl --user enable --now podman.socket` dan `sudo loginctl enable-linger <user>` (agar
     socket tetap berjalan saat Anda tidak login); rootful: `sudo systemctl enable --now podman.socket`.
4. Di Neximus, buka **Docker** (atau **Podman**), pilih server di pemilih host lalu klik **Connect**.
5. Pertama kali, periksa host key lalu klik untuk mempercayainya.
   *Yang terlihat:* *Connected to Docker on ...* dan container di server itu.

Tidak ada yang perlu dipasang di server untuk Neximus sendiri. Docker: `/var/run/docker.sock` di server diteruskan
lewat SSH, atau `docker system dial-stdio` dijalankan di sana. Podman: socket-nya diteruskan, atau dijangkau dengan
`socat`, `python3` atau `nc` di server.

*Kalau gagal:* *... Add the SSH user to the "docker" group (`sudo usermod -aG docker <user>`) and log in again.*:
lakukan langkah 3 di server.

Lanjutan: `DOCKER_HOST` (misalnya `unix://...` atau `ssh://user@host`) dan `CONTAINER_HOST`, yang diatur sebelum
Neximus dijalankan, mengubah arti **This machine**, sama seperti pada perintah `docker` dan `podman`.

## Containers

- Chip **All**, **Running**, **Stopped** dan kotak pencarian (nama, image, port, stack) menyaring daftar. Container
  dari satu proyek compose dikelompokkan bersama.
- Tombol pada container: **Start** / **Stop** / **Restart** / **Pause** / **Unpause**, **Terminal** (hanya yang
  berjalan), **Logs**, **Files**, **Inspect** (mount, statistik, dan JSON) dan **Delete** (klik lagi pada
  **Sure?**).
- Port yang dipublikasikan tampil sebagai tombol: di komputer ini tombol itu membuka `http://localhost:<port>` di
  browser.
- Daftar mengikuti event dari engine, jadi perubahan dari tempat lain (`docker compose up` di terminal) muncul
  sendiri.

### Menjalankan container

1. Klik **+ Run container**.
2. Ketik **Image**, misalnya `nginx:alpine`. Image yang belum ada akan di-pull dulu.
3. Opsional: **Name**, **Ports (host:container, separated by commas)** seperti `8080:80`, **Environment** (satu
   `KEY=value` per baris), **Volumes** (satu per baris, `host path or volume name : container path[:ro]`, atau **Add
   volume** untuk memilih), **Command**, **Restart policy** (`no`, `unless-stopped`, `always`, `on-failure`).
4. Opsi: **Keep a terminal open (-it), for images like ubuntu** dan **Remove when it stops (--rm)**.
5. Klik **Run**.
   *Yang terlihat:* container baru, dalam keadaan berjalan.

## Images

1. Ketik image di **Pull an image, e.g. nginx:alpine** lalu klik **Pull**.
   *Yang terlihat:* progresnya, lalu *Pulled ...*. **✕** membatalkan pull.
2. **Run** pada image membuka *Run container* dengan image itu.
3. **Delete** menghapus image (klik lagi pada **Sure?**). Image yang masih dipakai akan bertanya dulu sebelum hapus
   paksa.
4. **Remove dangling** menghapus image tanpa tag yang tidak dipakai container mana pun.

## Volumes

- **+ Create volume** membuat volume: **Local (the engine's own storage)**, **Folder on the host (bind)**, **NFS
  share** atau **CIFS / SMB share** (server, path, username, password, domain, mount options).
- **Files** membuka volume di tab Files. **Backup** menyimpan seluruh isinya sebagai `.tar.gz`. **Restore**
  membongkar `.tar` atau `.tar.gz` ke dalamnya (**Merge** atau **Replace**). **Clone** menyalinnya ke volume baru.
  **Details** menampilkan opsi dan JSON-nya.
- **Remove unused** menghapus semua volume yang tidak dipakai container. Datanya hilang untuk selamanya.
- Kartu di atas daftar menampilkan disk yang dipakai image, container, volume, dan build cache.

File volume, backup, restore, dan clone memakai container pembantu kecil (`busybox`, di-pull sekali) yang
disembunyikan dari daftar dan dihapus setelah 10 menit tidak dipakai.

## Terminal dan log

1. Pada container yang berjalan klik **Terminal**, atau buka tab **Terminal**, pilih container-nya, lalu klik
   **Open terminal**. **Command** bawaannya `bash`, kalau tidak ada `sh`; **User** opsional (misalnya `root` atau
   `1000:1000`).
   *Yang terlihat:* shell di dalam container.
2. **Logs** mengikuti output container (500 baris terakhir lebih dulu); pesan error (stderr) berwarna merah.
3. Setiap sesi adalah tab. Sesi tetap berjalan saat Anda pindah menu. Menutup tab mengakhiri sesinya.
4. Salin dengan memilih teks atau `Ctrl+Shift+C`, tempel dengan `Ctrl+Shift+V`.

## File di dalam container

1. Klik **Files** pada container (atau volume), atau buka tab **Files** lalu pilih.
2. Menjelajah: klik dua kali folder, `Backspace` naik, ketik path lalu tekan `Enter`, `F5` refresh.
3. **+ File**, **+ Folder**, **Upload** (atau jatuhkan file ke daftar), **Download** (folder diunduh sebagai
   `.tar`), **Rename** (`F2`), **Chmod**, **Delete** (`Del`), **Select all** (`Ctrl+A`).
4. **Edit** (atau `Enter`) membuka file teks (UTF-8, sampai 5 MB). Simpan dengan `Ctrl+S`.

Container yang berhenti, atau yang tidak punya shell, tetap bisa dibaca dan ditulisi, tapi tidak bisa untuk ganti
nama, chmod, atau hapus.

## Lihat juga

- [SSH dan SSH Keys](action:help.open:tutorial:ssh)
- [Publish: deploy dengan Docker](action:help.open:tutorial:publish)
- [Pemecahan masalah](action:help.open:tutorial:troubleshooting)
