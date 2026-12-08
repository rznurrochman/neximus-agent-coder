# Flow Publish

Gambar sebuah flow yang membangun aplikasi Anda, mengunggahnya ke server lewat SSH, memeriksanya, dan melakukan rollback kalau ada yang gagal.

## Apa itu flow

**Flow** adalah pipeline kecil yang digambar di kanvas, mirip n8n. Flow terdiri dari **node** yang disambung dengan
**kabel** (wire):

- **Trigger** memulai flow: klik **▶ Run**, jadwal, atau perubahan di sebuah folder.
- Node **action** dan **deploy** mengerjakan tugasnya: build di mesin ini, mengunggah folder, menjalankan perintah di
  server, menyalakan container.
- Node **logic** mengambil keputusan: health check, atau *If*.

Setiap action punya dua output: **✓** hijau (berhasil) dan **✗** merah (gagal). Node yang gagal mengikuti kabel ✗
miliknya, biasanya ke **Rollback**. Kalau node yang gagal tidak punya kabel ✗, run berhenti di situ.

Server yang dipakai adalah server yang Anda simpan di menu SSH (password, file key, alias `~/.ssh/config` atau
ssh-agent). Kalau belum ada, baca dulu [tutorial SSH](action:help.open:tutorial:ssh).

[Buka Publish](action:nav.publish)

## Tampilan

- **Kiri:** daftar flow, kotak pencarian, dan **Import**.
- **Tengah:** kanvas flow yang terbuka. Tombol di kanan bawah untuk zoom out (**−**), zoom in (**+**) dan
  menyesuaikan tampilan (**Fit**).
- **Kanan:** panel pengaturan (inspector) node yang dipilih. Kalau tidak ada node yang dipilih, panel ini berisi tips.
- **Bar atas sebuah flow:**

| Kontrol | Fungsinya |
|---|---|
| ☰ | menampilkan atau menyembunyikan daftar flow |
| kotak nama | nama flow |
| sakelar **Inactive** / **Active** | membolehkan trigger Schedule dan File change memulai flow sendiri |
| **↶** / **↷** | undo / redo |
| **+ Node** | menambah node |
| **Runs** | menampilkan riwayat run di bawah kanvas |
| **Duplicate** | menyalin flow (salinannya tidak aktif) |
| **Export** | menyimpan flow sebagai file |
| **Delete** | menghapus flow dan riwayat run-nya (bertanya dulu) |
| **▶ Run** / **■ Stop** | menjalankan flow dari trigger Manual, atau menghentikan run |
| ikon slider | menampilkan atau menyembunyikan panel pengaturan |

Perubahan tersimpan sendiri; bar menunjukkan kapan flow terakhir disimpan.

## Membuat flow pertama Anda

Contoh ini mem-publish aplikasi web: build di sini, unggah hasil build ke server, restart di sana, periksa apakah
aplikasi menjawab, dan rollback kalau tidak.

```
Run by hand → Build → Upload → Restart → Health check
                                            ✗ → Rollback
```

### Sebelum mulai

- Sebuah server yang tersimpan di [menu SSH](action:nav.ssh) dan bisa Anda login.
- `tar` di server (Upload folder mengirim satu aliran tar.gz). Lihat [tar](action:help.open:dep:tar).
- `ssh` di mesin ini: [cek ssh](action:help.open:dep:ssh).

### Langkah

1. Buka menu **Publish** lalu klik **+ New flow**.
2. Ketik nama, misalnya `Publish my app`, lalu konfirmasi.

   *Yang terlihat:* kanvas dengan satu node, **Run by hand** (trigger Manual), dan jendela **Add a node**.
3. Di **Add a node**, ketik `local` di **Search node types...** lalu pilih **Local command**.

   *Yang terlihat:* node baru tersambung setelah **Run by hand**, dan pengaturannya di kanan.
4. Di panel pengaturan, isi **Name** dengan `Build`.
5. Isi **Folder** dengan folder proyek Anda (ketik atau klik **Browse...**).
6. Di **Command**, ketik perintah build, satu per baris:

   ```bash
   npm ci
   npm run build
   ```

   Biarkan **Shell** pada **Default shell (Settings)** kecuali build Anda butuh shell lain.
7. Dengan **Build** terpilih, tekan `Tab` (atau klik **+ Node**) lalu pilih **Upload folder**.
8. Isi **Folder on this machine** dengan folder hasil build, misalnya `/home/me/projects/my-app/dist`.
9. Pilih **Server** Anda lalu klik **Test connection**.

   *Yang terlihat:* sistem server, user yang dipakai untuk login, dan mana yang tersedia di antara `tar`, `git`,
   `docker` dan `podman`.

   *Kalau gagal:* koneksi pertama meminta Anda memercayai host key server: periksa fingerprint-nya lalu terima. Key
   yang berubah ditampilkan sebagai peringatan: jangan diterima kecuali Anda tahu sebabnya. Error login berarti
   pengaturan server di menu SSH salah (user, password, key).
10. Isi **Target folder on the server**, misalnya `/var/www/my-app` (atau klik **Browse...** untuk memilihnya di
    server).
11. Biarkan **Strategy** pada **Releases + symlink**. Setiap unggahan masuk ke `target/releases/<waktu>`, dan
    `target/current` menunjuk ke rilis yang aktif. Arahkan web server atau service Anda ke `/var/www/my-app/current`.
12. Tambahkan node **SSH command** setelah **Upload** (`Tab`), beri nama `Restart`, pilih **Server** yang sama, isi
    **Folder on the server** dengan `{{release.path}}` lalu ketik perintahnya, misalnya:

    ```bash
    npm ci --omit=dev
    pm2 reload my-app
    ```
13. Tambahkan node **Health check** setelah **Restart**. Isi **URL** dengan alamat aplikasi Anda, misalnya
    `https://example.com/health`. Biarkan **Expected status** pada `200-399`.
14. Tarik dari output **✗** merah milik **Health check** ke tempat kosong lalu pilih **Rollback**.

    *Yang terlihat:* node **Rollback** tersambung ke output ✗. Biarkan **How** pada
    **Switch "current" back to the previous release**.
15. Klik **▶ Run**.

    *Yang terlihat:* setiap node menunjukkan statusnya di kanvas selama berjalan. Klik sebuah node dan buka tab
    **Output** untuk melihat apa yang dicetaknya, secara langsung. Saat run selesai, sebuah pesan memberi tahu bahwa
    flow sudah ter-publish, atau node mana yang gagal.

    *Kalau gagal:* klik node yang gagal dan baca **Output**-nya. Perbaiki pengaturannya lalu klik **▶ Run** lagi.
    Kalau pesannya "This flow has no Manual trigger", tambahkan node **Manual** (hanya dari node itu **▶ Run**
    dimulai).

## Menambah, menyambung dan mengedit node

- **Menambah node:** **+ Node**, `Tab` atau `N`, klik dua kali di kanvas, atau klik kanan kanvas > **Add a node
  here...**. Kalau satu node sedang terpilih, node baru langsung tersambung setelahnya.
- **Menyambung dua node:** tarik dari output sebuah node ke node lain. Kalau kabel dilepas di tempat kosong, jendela
  **Add a node** terbuka dan node baru sudah tersambung.
- **Mengedit node:** klik node itu. Tab **Settings** berisi **Name**, field-fieldnya dan **Variables**. Tab
  **Output** menampilkan apa yang dicetak node itu pada run yang sedang Anda lihat.
- **Melewati node sementara:** centang **Disabled (skip it, go on along its first output)**, atau klik kanan >
  **Disable**.
- **Klik kanan sebuah node:** **Settings**, **Output**, **Add a node after it...**, **Duplicate (Ctrl+D)**,
  **Disable** / **Enable**, **Delete (Del)**.

## Daftar node

| Grup | Node | Fungsinya |
|---|---|---|
| Triggers | **Manual** | memulai flow saat Anda klik **▶ Run** |
| Triggers | **Schedule** | memulai flow menurut jadwal cron selama flow aktif |
| Triggers | **File change** | memulai flow saat file di sebuah folder di mesin ini berubah, selama flow aktif |
| Deploy | **Upload folder** | menyalin folder dari mesin ini ke server sebagai satu aliran tar.gz lewat SSH (butuh `tar` di sana) |
| Deploy | **Git deploy** | clone atau pull repository git di server, atau di mesin ini lalu diunggah |
| Deploy | **Docker** | `docker compose up -d`, `docker build`, atau `docker run` yang mengganti container, di server |
| Deploy | **Podman** | sama, dengan `podman` (dan `podman compose` atau `podman-compose`) |
| Deploy | **Switch release** | mengarahkan `target/current` ke sebuah rilis |
| Deploy | **Rollback** | kembali ke rilis sebelumnya, menjalankan perintah rollback Anda sendiri, atau keduanya |
| Deploy | **Deploy site** | men-deploy site dari menu Sites di servernya |
| Actions | **Local command** | menjalankan perintah di mesin ini, misalnya test atau build |
| Actions | **SSH command** | menjalankan perintah di server: install, migrate, restart service... |
| Logic | **Health check** | memeriksa apakah sebuah URL menjawab sesuai harapan, dengan beberapa kali percobaan |
| Logic | **If** | mengambil kabel **true** atau **false**, misalnya berdasarkan output node sebelumnya |

### Pengaturan yang perlu Anda ketahui

- **Local command:** **Folder**, **Command** (gagal kalau keluar dengan kode bukan nol), **Shell**, **Timeout
  (minutes)** (bawaan 30).
- **Upload folder:** **Leave out** (satu pola per baris, bawaan `node_modules`, `.git`, `.env`), pohon
  **Files and folders to upload** (hilangkan centang yang tidak ingin diunggah), dan **Skip files whose time and size
  match the server** agar hanya file baru dan yang berubah yang dikirim. File yang Anda hapus di sini tetap ada di
  server.
- **Git deploy:** **Clone** **On the server** (server butuh git dan akses ke repository, misalnya deploy key) atau
  **On this machine, then upload to the server** (memakai login git Anda sendiri; server hanya butuh `tar`). Cara
  kedua bisa menjalankan **Command before upload** dan hanya mengunggah satu subfolder (misalnya `dist`). Lihat
  [git](action:help.open:dep:git).
- **Docker / Podman:** **Action** (compose, build atau run), **Folder on the server**, **Compose file**, **Env file**,
  **Pull newer images first**, **Build images (--build)**; untuk run: **Image**, **Container name**, **Ports**,
  **Environment**, **Volumes**, **Restart policy**, **Extra arguments**. Run di Podman punya **Start again after a
  server reboot**. Server butuh [Docker](action:help.open:dep:docker) atau [Podman](action:help.open:dep:podman), dan
  user SSH harus diizinkan memakainya.
- **SSH command:** **Folder on the server (optional)**, **Commands**, **Stop at the first failing command
  (set -e)** dan **Login shell (loads ~/.profile, e.g. for nvm)**, keduanya aktif secara bawaan.
- **Health check:** **Method** (GET, HEAD, POST), **Expected status** (`200`, `200-299` atau `200,204`), **Body must
  contain (optional)**, **Attempts** (10), **Seconds between attempts** (3), **Request timeout (seconds)** (10).
- **If:** **Value** (biasanya sebuah variabel), **Condition** (equals, does not equal, contains, does not contain,
  matches regex, is empty, is not empty, is greater than, is less than) dan **Compare with**.
- **Deploy site:** nama **Site** dari menu Sites dan **Deploy from** (pengaturan site itu sendiri, folder di mesin
  ini, atau repository git-nya). Lihat [Firewall, Proxy dan Sites](action:help.open:tutorial:network).

## Trigger dan sakelar Active

1. Tambahkan node **Schedule**. Ketik **Cron expression** (`menit jam tanggal bulan hari`, dalam zona waktu mesin
   ini), atau pilih dari **Presets...** (setiap 5 menit, setiap 15 menit, setiap jam, setiap hari pukul 02:00, hari
   kerja pukul 02:00, hari Minggu pukul 03:00).

   *Yang terlihat:* tiga waktu run berikutnya di bawah field. "Never runs." atau pesan merah berarti ekspresinya
   salah.
2. Atau tambahkan node **File change**: pilih **Folder on this machine**, opsional **Only these files** (misalnya
   `src/**`), dan **Ignore**. Perubahan dikumpulkan sampai tidak ada file yang berubah selama **Wait for quiet
   (seconds)** (5).

   > Abaikan folder tempat build Anda menulis (`dist`, `build`...), kalau tidak setiap build akan memulai flow lagi.
3. Ubah sakelar di bar atas dari **Inactive** ke **Active**.

   *Yang terlihat:* pesan bahwa trigger schedule / file change sudah menyala. Kalau flow tidak punya trigger seperti
   itu, pesannya memberi tahu.

Trigger hanya berjalan selama Neximus terbuka (di jendela atau di tray). **▶ Run** selalu bisa dipakai, aktif atau
tidak. Sebuah run tidak pernah tumpang tindih dengan run lain dari flow yang sama: trigger yang muncul di tengah run
akan dijalankan sekali lagi sesudahnya, dan **▶ Run** memberi tahu bahwa flow sedang berjalan.

## Rilis (releases)

**Upload folder** dan **Git deploy** punya **Strategy**:

- **Releases + symlink** (bawaan): `target/releases/<waktu>` dengan `target/current` sebagai symlink ke rilis yang
  aktif. **Keep releases** (5) menghapus rilis lama; rilis yang aktif selalu disimpan.
- **Directly into the target folder**: file langsung masuk ke folder target.

Hilangkan centang **Switch "current" to the new release right away** untuk menyiapkan rilis baru dulu (misalnya SSH
command di `{{release.path}}`) lalu pindah nanti dengan node **Switch release**.

## Variabel

Setiap pengaturan bisa memakai variabel. Buka **Variables** di pengaturan node lalu klik salah satu untuk
menyisipkannya ke field terakhir yang Anda ketik.

| Variabel | Nilai |
|---|---|
| `{{release.path}}` | folder rilis yang dibuat run ini |
| `{{release.name}}` | namanya (cap waktu) |
| `{{release.base}}` | folder target |
| `{{release.previous}}` | rilis yang aktif sebelumnya |
| `{{git.commit}}` / `{{git.message}}` | commit yang di-deploy oleh Git deploy, dan pesannya |
| `{{trigger.type}}` | `manual`, `schedule` atau `watch` |
| `{{trigger.files}}` | file yang berubah (File change) |
| `{{flow.name}}` / `{{run.id}}` | flow ini / run ini |
| `{{date.date}}` | `YYYY-MM-DD` |
| `{{nodes["Build"].output}}` | output node bernama Build |

## Run dan output

1. Klik **Runs** di bar atas.

   *Yang terlihat:* 30 run terakhir dengan **State**, **Started**, **Trigger**, **Duration**, **Release** dan
   **Error**.
2. Klik sebuah run untuk melihatnya lagi di kanvas, lalu klik sebuah node untuk melihat **Output**-nya.
3. **Hide** di bar atas kanvas menghapus hasil run dari kanvas. **Clear history** menghapus run yang tersimpan
   (bertanya dulu).

Untuk menghentikan run, klik **■ Stop**: perintah yang sedang berjalan dihentikan paksa.

## Import dan export

- **Export** menyimpan flow sebagai file `.neximus-flow.json`. Password dan token tidak ikut; sebuah pesan
  menyebutkan apa saja yang dibuang.
- **Import** (di atas daftar flow) membaca file seperti itu (**Choose file...**) atau JSON yang ditempel (satu flow
  atau daftar flow). **Check** menampilkan semua masalah sebelum apa pun disimpan. Flow hasil import mulai dalam
  keadaan **inactive**; nama yang sudah dipakai mendapat tambahan "(imported)".
- **Let an agent write it:** di jendela Import pilih sebuah agent, lalu **Copy prompt** (tempel ke CLI agent) atau
  **Write guide file** (menulis `NEXIMUS-PUBLISH.md` ke foldernya dan menyalin prompt pendek). Agent menulis
  `neximus-flows.json`; **Load its file** memasukkannya ke jendela. Lalu **Check** dan **Import**.

## Tombol di kanvas

| Tombol | |
|---|---|
| `Ctrl+Z` | undo |
| `Ctrl+Y` / `Ctrl+Shift+Z` | redo |
| `Ctrl+A` | pilih semua node |
| `Ctrl+D` | duplikat node yang dipilih |
| `Tab` / `N` | tambah node (setelah node yang dipilih) |
| `0` | muatkan seluruh flow ke tampilan |
| `Esc` | batalkan pilihan |
| `Delete` | hapus node yang dipilih (atau kabel yang dipilih) |
| roda mouse | zoom |
| tarik latar belakang | geser tampilan |
| klik dua kali di kanvas | tambah node di situ |
| klik kanan | menu node, atau **Add a node here...** / **Fit the view** di kanvas |

## Kalau ada masalah

- **"This flow has no Manual trigger."** Tambahkan node **Manual**. **▶ Run** hanya dimulai dari node itu.
- **"... is already running."** Tunggu run selesai, atau klik **■ Stop**.
- **Upload folder gagal di server.** Pastikan `tar` terpasang di sana (**Test connection** menampilkannya).
- **Node Docker / Podman gagal dengan "permission denied".** User SSH tidak diizinkan memakai engine-nya. Lihat
  [tutorial Containers](action:help.open:tutorial:containers).
- **Jadwal tidak berjalan.** Flow harus **Active**, dan Neximus harus sedang berjalan pada waktu itu.
- **Setiap build memulai flow lagi.** Tambahkan folder build ke **Ignore** di trigger File change.
