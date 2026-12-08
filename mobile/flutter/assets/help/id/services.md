# Services, Cron Jobs, dan Monitor

Kelola service dan timer systemd, cron job, serta tampilan langsung ala btop untuk komputer ini atau server Linux lewat SSH.

## Tempat menu ini bekerja

Ketiga menu ini bekerja di **This machine** (komputer tempat Neximus berjalan, tanpa SSH) atau di server **SSH**
tersimpan yang menjalankan Linux. Ketiganya berbagi satu koneksi per server: sambungkan sekali di Services, dan Cron
Jobs ikut memakainya.

- Tambahkan server Anda dulu di menu SSH: [Tutorial SSH](action:help.open:tutorial:ssh).
- Services butuh systemd di server. Cron Jobs butuh perintah `crontab`. Menulis file butuh `base64` (coreutils).
- Tidak ada yang dipasang di server: Neximus menjalankan perintah shell singkat lewat SSH.

## Menyambung ke sebuah mesin

1. Buka **Services** (atau **Cron Jobs**) di rail.
2. Di bar atas, pilih **This machine** atau server tersimpan di daftar.
   *Yang terlihat:* *not connected* dan panel yang menyebutkan tujuan koneksinya.
3. Klik **Connect**.
   *Yang terlihat:* pada koneksi pertama, *Trust this server?* dengan fingerprint server. Periksa lalu setujui.
   Setelah itu titiknya menjadi hijau dan bar menunjukkan user dan host.
   *Kalau gagal:*
   - *No SSH servers yet*: tambahkan server dengan **+ Add server** di menu SSH. **Open the SSH menu** membawa Anda ke sana.
   - *Host key changed*: kunci server berbeda dari yang pernah dilihat Neximus. Lanjutkan hanya kalau Anda tahu
     sebabnya (misalnya server baru diinstal ulang).
   - *Login failed ... wrong password or key not accepted*: perbaiki login server di menu SSH.
4. Klik **Disconnect** kalau sudah selesai. Password sudo yang diketik untuk server ini ikut dilupakan.

## sudo: perubahan yang butuh root

Membaca tidak butuh root. Perubahan (start, stop, edit unit, crontab root, job user lain) dijalankan lewat `sudo`
kalau user Anda bukan root.

- **Di server:** Neximus memakai password SSH tersimpan untuk sudo. Kalau tidak ada, atau sudo menolaknya, sebuah
  dialog meminta password sudo. Password itu disimpan di memori sampai Anda memutus koneksi, dan tidak pernah disimpan ke disk.
- **Di This machine:** Neximus meminta password sudo Anda sendiri sekali. Password itu hanya ada di memori, sampai
  Neximus ditutup atau Anda mengklik **Forget it** di **Settings > sudo**.
- Tombol **sudo** di bar memungkinkan Anda mengetik password lebih dulu.

*Kalau gagal:* *sudo did not accept the password of ...* berarti password-nya salah. Ketik lagi.

## Services (systemd)

[Buka Services](action:nav.services)

### Mencari service

1. Sambungkan (lihat di atas).
   *Yang terlihat:* tabel dengan **Service**, **State**, **Sub**, **At boot**, dan **Description**.
2. Pakai tombol filter: **All**, **Running**, **Failed**, **At boot**, **Yours** (file unit di `/etc/systemd/system`).
3. Ketik di *Search name or description...* untuk mempersempit daftar.
4. Daftar di samping kotak pencarian berganti antara **System services**, **User services (--user)**,
   **System timers**, dan **User timers (--user)**.

*Kalau gagal:* *No user services. The user systemd manager may not be running for this SSH session* berarti user SSH
tidak punya systemd user manager. Itu butuh sesi login atau `loginctl enable-linger <user>` di server.

### Start, stop, dan melihat log

1. Klik sebuah service di tabel.
2. Pakai tombol di bawah tabel: **Start**, **Stop**, **Restart**, **Enable** / **Disable** (jalan saat boot), dan **Unmask**.
   *Yang terlihat:* status baru di tabel.
   *Kalau gagal:* *... failed. Open "Status & logs" to see why.*
3. Klik **Status & logs** (atau klik dua kali barisnya) untuk melihat `systemctl status` dan baris terakhir journal-nya.

Menghentikan atau menonaktifkan service inti (misalnya `ssh`) akan ditanyakan dulu, supaya Anda tidak terkunci di luar.

### Menambah service sendiri

1. Klik **+ New service**.
   *Yang terlihat:* dialog *New service*, dengan **Form** dan **Unit file**.
2. Isi form-nya:
   - **Name**, **Description**.
   - **Command (ExecStart, with the full path of the program)**, misalnya `/usr/bin/node /srv/app/server.js`.
   - **Working directory (optional)**, **Run as user (empty: root)**.
   - **Environment (one KEY=value per line)**.
   - **Type** (simple, exec, forking, oneshot, notify), **Restart** (no, on-failure, always, on-abnormal),
     **Restart after (seconds)**.
   - **Start after (After=)** dan **Started by (WantedBy=)**.
3. Centang **Start at boot (systemctl enable)** dan **Start it now** kalau perlu.
4. Klik **Save**.
   *Yang terlihat:* service-nya di tabel (filter **Yours**). Unit disimpan di `/etc/systemd/system`
   (service user di `~/.config/systemd/user`).
   *Kalau gagal:* *Saved, but it did not start* berarti file tersimpan tetapi programnya gagal. Buka **Status & logs**.

Klik **Unit file** kalau Anda ingin menulis unit sebagai teks.

### Edit atau hapus

- **Edit** membuka unit di form kalau form mencakup seluruh isinya, kalau tidak sebagai teks. Mengedit unit bawaan
  paket menyimpan salinan lengkap di `/etc/systemd/system`, yang menggantikan unit paket.
- **Delete** bertanya *Sure?* dulu. Service milik Anda dihentikan dan dinonaktifkan, lalu file unitnya dihapus. Untuk
  salinan unit paket, hanya salinannya yang dihapus dan unit paket dipakai lagi.

## Cron Jobs

[Buka Cron Jobs](action:nav.cron)

### Melihat job

1. Sambungkan (bar yang sama dengan Services).
2. Pilih job milik siapa di daftar: *Crontab of namaanda (you)*, milik root, milik user lain, atau
   **System (/etc/crontab, /etc/cron.d)**.
   *Yang terlihat:* satu kartu per job dengan jadwal dalam kata-kata, jadwal berikutnya, dan user-nya. Sebuah baris
   menjelaskan bahwa waktunya mengikuti jam server.
3. Ketik di *Search name, command, schedule...* untuk mempersempit daftar.

*Kalau gagal:* *This server has no crontab command* berarti cron belum terpasang. Pasang di server, misalnya
`sudo apt install cron` (Debian/Ubuntu) atau `sudo dnf install cronie` (Fedora/RHEL).

### Menambah job

1. Klik **+ New job**.
2. Opsional: ketik **Name**. Nama disimpan sebagai baris komentar di atas job.
3. Atur jadwalnya: klik preset (**Every minute**, **Every 5 min**, **Hourly**, **Daily 02:00**, **Weekdays 08:00**,
   **Monthly**, **At boot**, ...), atau ketik lima kolom **Minute**, **Hour**, **Day**, **Month**, **Weekday**
   (atau `@reboot`, `@daily`, ...).
   *Yang terlihat:* jadwal dalam kata-kata dan beberapa jadwal berikutnya di bawah kolom.
4. Untuk job sistem, pilih user di **Run as user**.
5. Ketik **Command**. Pakai path lengkap: cron berjalan dengan `PATH` pendek dan tanpa profil shell Anda. Tulis `%`
   biasa sebagai `\%`.
6. Klik **Save**.
   *Yang terlihat:* *Job added*. Job sistem baru masuk ke `/etc/cron.d/neximus`.

### Tindakan lain

- **Edit** mengubah job. **Disable** menjadikannya komentar (tetap ada di file); **Enable** menyalakannya lagi.
- **Delete** bertanya sekali lagi, lalu menghapus job dan baris namanya. Baris lain tidak berubah.
- **Run now** menjalankan perintah sekali sebagai user job, dari folder home-nya, dan menampilkan output serta exit
  code-nya. Berhenti setelah 5 menit. Environment cron tidak disalin, jadi hasilnya bisa berbeda dari run terjadwal.
- **Cron log** menampilkan yang baru-baru ini dicatat cron (journal, `/var/log/cron`, atau syslog).

Kalau file di server berubah sementara itu, perubahan ditolak: klik **↻** lalu coba lagi.

## Monitor

[Buka Monitor](action:nav.monitor)

Menu **Monitor** menampilkan komputer ini dan setiap server SSH tersimpan. Sebuah script singkat yang hanya membaca
`/proc`, `/sys`, `df`, dan `ps`; tidak ada yang dipasang di server.

### Ringkasan

1. Buka **Monitor**.
   *Yang terlihat:* satu kartu per mesin dengan CPU, memori, disk paling penuh, GPU, jaringan, load, suhu, dan garis CPU.
2. Klik nama mesin untuk membuka detailnya.
   *Kalau gagal:* *The host key of this server is not trusted yet.* Klik **Check the host key and connect**.

### Detail

- **Live** menampilkan beberapa menit terakhir, dibaca setiap 1,5 detik. **1h**, **6h**, **24h**, dan **7d**
  menampilkan riwayat (hanya untuk mesin yang monitoring-nya menyala).
- Bagian: **CPU** (setiap core), **Memory** (memori dan swap), **Network**, **Disks**, **GPU** (NVIDIA, dengan
  `nvidia-smi`), **Docker containers** (kalau ada Docker), dan **Processes**.
- **Processes:** saring berdasarkan nama, perintah, user, atau pid; **Tree** menampilkannya sebagai pohon. Klik dua
  kali sebuah proses untuk mengirim sinyal (**Terminate (TERM)**, **Kill (KILL)**, **Hang up (HUP)**,
  **Pause (STOP)** / **Continue (CONT)**) atau **Renice** (-20 = prioritas tertinggi, 19 = terendah). Proses milik
  user lain butuh sudo.
- **← All** kembali ke ringkasan.

### Monitoring dan alert

1. Di kartu mesin, nyalakan **Monitoring**.
   *Yang terlihat:* mesin dibaca setiap 10 detik, juga saat menu ini tertutup. Riwayat disimpan di `monitor.db`
   (setiap sampel selama satu jam, lalu rata-rata per menit).
2. Klik **Alerts...**.
   *Yang terlihat:* dialog *Monitor alerts*, dengan empat aturan awal: CPU dan memori di atas 90 % selama 5 menit,
   disk di atas 90 %, dan tidak terjangkau selama 2 menit.
3. Klik **+ Add rule** untuk menambah aturan: CPU, Memory, Swap, Disk (fullest mount), Load (1 min), CPU temperature,
   GPU, atau Unreachable, dengan batas dan jumlah menit, untuk semua mesin yang dipantau atau satu mesin.
4. Atur **Keep history for (days, 1 to 90)** dan centang **Desktop notifications** kalau ingin notifikasi saat alert
   menyala atau padam.
5. Klik **Save**.
   *Yang terlihat:* *Alert rules saved*. Alert yang menyala tercantum di **Recent alerts**; **Clear** mengosongkan daftar itu.

## Terkait

- [SSH](action:help.open:tutorial:ssh): menambah server.
- [Firewall, Proxy, dan Sites](action:help.open:tutorial:network): menu server lainnya.
- [Pemecahan masalah](action:help.open:tutorial:troubleshooting): permintaan sudo.
