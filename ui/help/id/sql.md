# Database SQL

Hubungkan ke database MySQL / MariaDB, PostgreSQL, dan SQLite, jelajahi tabelnya, jalankan SQL, dan ubah baris di grid.

## Apa yang dilakukan menu SQL

Menu **SQL** adalah alat database bergaya DBeaver. Di kiri, di bawah **Databases**, ada koneksi yang Anda simpan
dalam tiga tab: **Navigator** (pohon setiap database), **Scripts** (file `.sql` yang disimpan), dan **History**
(perintah yang pernah dijalankan pada sebuah koneksi). Di kanan ada tab: editor SQL, tabel, diagram ER, dan alat.

[Buka SQL](action:nav.sql)

### Database yang didukung

| Database | Di versi ini |
|---|---|
| MySQL / MariaDB | ya (port bawaan 3306) |
| PostgreSQL | ya (port bawaan 5432) |
| SQLite | ya (file database di mesin ini) |
| SQL Server | koneksinya bisa disimpan, tetapi belum bisa terhubung di aplikasi native |

> SQL Server memerlukan driver yang belum ada di build ini. Koneksi SQL Server yang tersimpan tetap disimpan;
> untuk sementara gunakan aplikasi Electron untuknya.

## Menambah koneksi

1. Buka menu **SQL**.
2. Klik **+ Connection** (di atas panel kiri, atau **+ New connection** di bilah atas).
   *Yang terlihat:* dialog **Add connection**.
3. Pilih **Database type**: MySQL / MariaDB, PostgreSQL, SQLite, atau SQL Server.
4. Bila mau, ketik **Name** (misalnya `shop production`) dan pilih warna dengan tombol warna di sebelahnya.
5. Untuk MySQL / MariaDB dan PostgreSQL, isi:
   - **Host** (`localhost` atau `db.example.com`) dan **Port** (kosong berarti port bawaan).
   - **User** dan **Password**.
   - **Database (optional)**: database yang dibuka pertama kali.
   - **Encryption (TLS)**: **Off**, **On, without checking the certificate**, atau **On, and the certificate must be valid**.
6. Untuk SQLite, isi **Database file on this machine** (ketik path-nya atau klik **Browse…**). File yang belum
   ada akan dibuat saat Anda terhubung.
7. Biarkan **Save the password** dicentang agar password disimpan (terenkripsi untuk pengguna Anda di mesin ini).
   Hapus centangnya agar Anda ditanya password setiap kali terhubung.
8. Pilih **Kind of data**: **Development**, **Test**, atau **Production**. Koneksi production selalu bertanya
   sebelum menjalankan perintah yang merusak data.
9. Centang **Read-only: never change anything** bila koneksi ini tidak boleh menulis apa pun. Koneksi read-only
   tidak bisa menjalankan perintah tulis, mengubah grid, mengubah struktur, atau mengimpor.
10. Klik **Test connection**.
    *Yang terlihat:* baris hijau seperti `Connected: PostgreSQL 16.2` di bawah formulir.
    *Kalau gagal:* baris merah menampilkan pesan dari database. Periksa host, port, user, dan password. Bila
    database hanya mendengarkan di servernya sendiri, gunakan tunnel SSH (di bawah).
11. Klik **Add connection**.
    *Yang terlihat:* koneksi muncul di pohon **Navigator**, dengan pesan `Added <nama>`.

### Menjangkau database lewat tunnel SSH

Database yang hanya mendengarkan di servernya (misalnya MySQL yang terikat ke `127.0.0.1`) bisa dijangkau lewat
server SSH yang tersimpan.

1. Simpan dulu servernya di menu SSH (lihat [tutorial SSH](action:help.open:tutorial:ssh)).
2. Di dialog koneksi, buka **Reach it through an SSH tunnel** dan pilih server tersebut, bukan
   **No tunnel: connect directly**.
3. Isi **Host** sebagaimana dilihat dari server itu: untuk database di server itu sendiri, ketik `127.0.0.1`.
4. Klik **Test connection**.
   *Yang terlihat:* `Connected through <server>: ...`.
   *Kalau gagal:* pada koneksi pertama, Neximus menampilkan sidik jari (fingerprint) host key server SSH dan
   bertanya apakah Anda memercayainya. Pilih ya untuk lanjut. Bila muncul peringatan bahwa kuncinya **CHANGED**,
   jangan percayai kecuali Anda tahu server itu baru dipasang ulang.

### Mengubah, menggandakan, atau menghapus koneksi

Klik kanan koneksi di pohon: **Edit connection…**, **Duplicate**, atau **Delete…**. Menghapus koneksi juga
menghapus riwayat query-nya; database itu sendiri tidak disentuh. Jenis database tidak bisa diubah saat mengedit
koneksi.

## Terhubung dan menjelajahi pohon

1. Klik dua kali sebuah koneksi di **Navigator**.
   *Yang terlihat:* koneksi terbuka dan menampilkan database-nya (dan schema di PostgreSQL), lalu tabel, view,
   procedure, function, sequence, dan trigger. Di bawah tabel ada kolom, index, dan foreign key-nya.
   *Kalau gagal:* bila password tidak disimpan, Neximus menanyakannya. Bila password tersimpan "could not be
   decrypted", edit koneksinya dan ketik ulang password.
2. Ketik di **Filter tables, views...** untuk menampilkan nama yang cocok saja.
3. Klik dua kali tabel atau view untuk membuka datanya.
4. Pilih sebuah node lalu tekan `F5` untuk memuat ulang (atau klik kanan > **Refresh**).

### Menu klik kanan pada pohon

| Pada | Aksi |
|---|---|
| koneksi | **Connect** / **Disconnect**, **New SQL script**, **ER diagram** (bila tidak ada database terpisah), **Sessions**, **Users and privileges**, **Backup / Restore**, **Create database…**, **Refresh**, **Edit connection…**, **Duplicate**, **Delete…** |
| database | **New SQL script**, **ER diagram**, **New table…**, **Backup / Restore**, **Create schema…**, **Refresh**, **Drop database…** |
| schema | **New SQL script**, **ER diagram**, **New table…**, **Refresh**, **Drop schema…** |
| tabel atau view | **Open data**, **Edit structure** (tabel), **View DDL**, **New script: SELECT**, **Export…**, **Import CSV…** (tabel), **Copy name**, **Refresh**, **Truncate…** (tabel), **Drop table…** / **Drop view…** |
| procedure, function, sequence, atau trigger | **View DDL**, **Copy name**, **Drop…** |
| kolom | **Copy name** |

Isi menu bergantung pada jenis database dan apakah koneksinya sedang terhubung. Aksi yang menulis disembunyikan
pada koneksi read-only. Setiap drop atau truncate menampilkan perintahnya dan bertanya dulu.

Saat tabel, view, procedure, function, sequence, atau trigger dipilih, `Delete` menghapusnya (setelah konfirmasi).

## Menulis dan menjalankan SQL

1. Klik **+ Script** (di atas tab), **New SQL script** di halaman sambutan, atau klik kanan koneksi atau database >
   **New SQL script**.
   *Yang terlihat:* tab editor dengan pemilih koneksi dan database di toolbar-nya.
2. Periksa koneksi dan database di dua pemilih di kiri toolbar.
3. Ketik sebuah perintah. Nama dilengkapi otomatis saat Anda mengetik; tekan `Ctrl+Space` untuk meminta usulan
   (kata kunci, tabel, kolom) kapan saja.
4. Tekan `Ctrl+Enter` (atau **▶ Run**) untuk menjalankan perintah di posisi kursor, atau teks yang dipilih.
   *Yang terlihat:* hasilnya berupa grid di bawah editor. Perintah dengan beberapa hasil mendapat satu tab per hasil.
   *Kalau gagal:* tab **Output** menampilkan error-nya, dan editor menandai lokasi yang disebut database.
5. Tekan `Alt+X` (atau **▶▶ Script**) untuk menjalankan seluruh skrip, perintah demi perintah.
   *Yang terlihat:* satu baris per perintah di **Output** (waktu, jumlah baris, error). Eksekusi berhenti di error
   pertama.
6. Untuk menghentikan perintah yang lama, klik **■ Cancel**.

### Tombol keyboard di editor

| Tombol | |
|---|---|
| `Ctrl+Enter` | jalankan perintah di posisi kursor, atau pilihan |
| `Alt+X` | jalankan seluruh skrip |
| `Ctrl+Shift+E` | tampilkan rencana eksekusi perintah di kursor (**Explain**) |
| `Ctrl+Space` | lengkapi nama |
| `Ctrl+S` | simpan sebagai skrip |

### Lainnya di toolbar editor

- **Explain** menampilkan rencana eksekusi perintah sebagai pohon. **Shift+klik** pada **Explain** menjalankan dan
  mengukurnya (ANALYZE); perintah yang mengubah data di-rollback sesudahnya, dan Neximus bertanya dulu.
- **Auto-commit**: matikan, maka perintah di tab itu berjalan dalam transaksi sampai Anda klik **Commit** atau
  **Rollback**.
- **Rows** membatasi jumlah baris yang diambil di awal. Di bawah grid, **Fetch more** memuat baris berikutnya dan
  **All** memuat sisanya.
- `UPDATE` / `DELETE` tanpa `WHERE`, menghapus database, dan setiap perintah yang merusak data pada koneksi
  production meminta konfirmasi (**Run anyway**).
- **Save as…** (`Ctrl+S`) menyimpan skrip sebagai file `.sql` di folder data Neximus. Skrip itu lalu muncul di tab
  **Scripts** di kiri (**Open**, **Rename…**, **Delete…**).
- Tab **History** menampilkan perintah yang dijalankan pada koneksi yang dipilih di sana. **Clear** menghapusnya.

## Grid hasil

Grid hanya menggambar bagian yang terlihat, jadi hasil besar tetap cepat.

- Klik judul kolom untuk mengurutkan, seret tepinya untuk mengubah lebar.
- Ketik di **Filter these rows** untuk menyaring baris yang sudah diambil.
- Seret atau Shift+klik untuk memilih sel; panah, `Page Up` / `Page Down`, `Home` / `End`, dan `Tab` untuk
  berpindah; `Ctrl+A` memilih semuanya.
- `Ctrl+C` menyalin pilihan; `Ctrl+Shift+C` menyalinnya beserta nama kolom. Klik kanan > **Copy as JSON**
  menyalinnya sebagai JSON.
- `F4` (atau klik kanan > **View value…**) menampilkan teks panjang, JSON (**Format JSON**), atau nilai biner
  secara utuh.
- `Ctrl+E` (atau klik kanan sel atau nomor baris > **View row…**) menampilkan baris sebagai formulir.
- **Export** menulis hasil ke file (lihat di bawah).

### Mengubah satu baris lewat formulir

Klik kanan sebuah baris (selnya atau nomornya) > **Edit row…**, atau tekan `Ctrl+E`, di tab **Data** sebuah tabel
atau pada hasil yang bisa diubah (lihat di bawah). Tidak perlu pindah ke **Edit** dulu.

1. *Yang terlihat:* setiap kolom baris itu dengan nama, tipe, dan tandanya (**key**, **auto**, **generated**,
   **required**, nilai default). Setiap kolom punya isian yang sesuai tipenya: kotak centang untuk boolean, isian
   angka untuk angka, isian tanggal atau jam dengan **Today** / **Now**, editor beberapa baris untuk teks panjang
   dan JSON, serta kotak **NULL** bila kolomnya boleh NULL. Kolom kunci dan kolom generated tampil abu-abu: tidak
   bisa diubah di sini.
2. Ubah nilainya lalu klik **Save**.
   *Yang terlihat:* perintah `UPDATE` yang akan dijalankan, dengan nilainya tertulis (merah pada koneksi
   production). Klik **Save** lagi untuk menjalankannya; baris dimuat ulang dengan isi database sekarang.
   *Kalau gagal:* nilai yang tidak cocok dengan tipenya (angka, tanggal, JSON) disebut di bawah formulir; error
   database ditampilkan dan tidak ada yang disimpan. **Cancel** di konfirmasi membuka formulir lagi dengan isian
   Anda.
3. **Stage in the grid** menyimpan perubahan bersama perubahan lain yang disiapkan (disimpan dengan **Save** di
   bagian bawah); **Cancel** membuangnya.

Pada koneksi read-only formulir hanya menampilkan baris.

### Memilih baris dengan kotak centang

1. Klik **Select** di atas grid (tab Data tabel) atau di bagian bawah sebuah hasil.
   *Yang terlihat:* kotak centang di depan setiap baris, satu di atas nomor baris, dan bilah *N selected* dengan
   **Delete**, **Download**, **Copy**, dan **Duplicate**.
2. Centang baris: klik kotaknya (`Shift`+klik mencentang semua baris dari yang terakhir diklik), atau pilih sel
   lalu tekan `Space`. Kotak di atas nomor baris mencentang semua baris yang tampil, atau tidak satu pun. Centang
   tetap ada saat menggulir, memuat baris lagi, mengurutkan, atau menyaring.
3. Pilih tindakan:
   - **Delete** menghapus baris yang dicentang menurut kuncinya. Perintah `DELETE` ditampilkan dulu.
   - **Download** menyimpannya sebagai CSV, JSON, Excel (.xlsx), SQL INSERT, atau SQL UPDATE.
   - **Copy** menyalinnya sebagai teks berpisah tab (ditempel sebagai sel di spreadsheet), JSON, atau SQL INSERT.
   - **Duplicate** menyisipkan salinannya; kunci dan kolom generated diisi database (auto increment, default).
     Perintah `INSERT` ditampilkan dulu.
   *Kalau gagal:* **Delete** dan **Duplicate** butuh hasil yang bisa diubah dan tidak ada perubahan yang
   disiapkan; perintahnya berjalan dalam satu transaksi, jadi tidak ada yang berubah bila satu gagal.
4. Tekan `Escape` atau klik **Select** lagi untuk keluar.

## Mengubah data di grid

Tab **Data** sebuah tabel bisa diubah, begitu pula hasil query yang semua kolomnya berasal dari satu tabel beserta
kuncinya. Tabel perlu primary key, atau unique index tanpa NULL, agar bisa diubah.

1. Buka sebuah tabel (klik dua kali di pohon) atau jalankan `SELECT` pada satu tabel.
   *Yang terlihat:* grid, awalnya read-only. Bagian bawah menulis *read-only (editable)*.
2. Klik **Edit** di bagian bawah (di sebelah **Read only**).
   *Yang terlihat:* tombol **+ Row**, **Duplicate**, **Delete**, **SQL**, **Save**, dan **Cancel**.
   *Kalau gagal:* pada koneksi read-only, atau pada hasil yang bukan satu tabel berkunci, tidak ada tombol **Edit**.
3. Ubah sebuah sel: klik dua kali, tekan `F2` atau `Enter`, atau langsung mengetik. Tekan `Enter` untuk menyimpan
   nilainya atau `Escape` untuk membatalkan.
4. Gunakan tombol lain sesuai kebutuhan:
   - `Delete` mengisi sel yang dipilih dengan `NULL`.
   - `Ctrl+Delete` (atau **Delete**) menghapus baris yang dipilih.
   - **+ Row** menambah baris, **Duplicate** menambah salinan baris yang dipilih.
   - `Ctrl+E` (atau klik kanan > **Edit row…**) membuka baris sebagai formulir (lihat *Mengubah satu baris lewat
     formulir* di atas). Klik kanan > **Add row with form…** melakukan hal yang sama untuk baris baru
     (**Apply (stage)** menyiapkannya).
   *Yang terlihat:* sel yang diubah, baris baru, dan baris yang dihapus disorot. Belum ada yang ditulis.
5. Klik **SQL** untuk melihat perintah yang akan dijalankan.
6. Klik **Save**.
   *Yang terlihat:* perubahan disimpan dalam satu transaksi dan baris dimuat ulang.
   *Kalau gagal:* error ditampilkan dan tidak ada yang disimpan. Perbaiki nilainya atau klik **Cancel** untuk
   membuang semua perubahan yang disiapkan.

Anda baru bisa kembali ke **Read only** bila tidak ada perubahan yang disiapkan: simpan atau batalkan dulu.

### Lainnya di tab Data

- **WHERE**: ketik kondisi (misalnya `status = 'paid' AND total > 100`) lalu tekan `Enter` untuk menyaring di
  server. **Clear filter** menghapusnya.
- **Count** menghitung baris yang cocok dengan filter; **Load more** memuat lebih banyak baris; **Refresh** memuat
  ulang.
- **Open in SQL editor** membuka query yang sama di tab editor.

## Struktur tabel

- Klik kanan tabel > **Edit structure**, atau database atau schema > **New table…**.
- Formulirnya berisi **Columns** (nama, tipe, **Not null**, default, **PK**, auto increment, komentar;
  **+ Column**), **Indexes** (**+ Index**, **Unique**), dan **Foreign keys** (**+ Foreign key**, **On delete**,
  **On update**).
- **Show SQL** menampilkan perintahnya; **Save** menampilkannya lagi sebelum dijalankan. **Reset** membuang
  perubahan Anda.
- SQLite hanya bisa menambah dan mengganti nama kolom secara langsung. Perubahan lain membangun ulang tabel (tabel
  baru, salin baris, hapus tabel lama) dalam satu transaksi.
- Tab **DDL** menampilkan perintah yang membuat objek tersebut.

## Ekspor dan impor

- **Export** (di bawah grid hasil, atau klik kanan tabel > **Export…**): pilih **CSV**, **Excel (.xlsx)**,
  **JSON**, atau **SQL INSERT statements**, lalu pilih file. Untuk CSV Anda bisa menambahkan byte order mark agar
  Excel versi lama membaca UTF-8 dengan benar.
- **Import CSV…** (klik kanan tabel): pilih file CSV, periksa pratinjaunya, dan pasangkan setiap kolom tabel dengan
  kolom CSV (**Gets the CSV column**). Seluruh file dimasukkan dalam satu transaksi: bila satu baris gagal, tidak
  ada yang diimpor.

## Backup dan restore

1. Klik kanan koneksi atau database > **Backup / Restore**.
   *Yang terlihat:* tab **Backup and restore**, yang menyebutkan alat yang ditemukannya.
2. Pilih **Action**: **Backup (dump) a database to a file** atau **Restore a database from a file**.
3. Pilih **Database**.
4. Untuk MySQL / MariaDB dan PostgreSQL, pilih tempat **Run the tools on**: mesin ini, atau server SSH dari
   tunnel-nya.
5. Pilih **Format** bila tersedia (PostgreSQL: skrip SQL atau arsip custom; SQLite: salinan file atau skrip SQL).
   Bila perlu centang **Structure only (no rows)** atau **Rows only (no structure)**.
6. Tentukan **File** lalu klik **Start backup** (atau **Start restore**).
   *Yang terlihat:* sebuah job dengan log langsung di bawah **Jobs**. Job tetap berjalan saat Anda memakai menu lain.
   *Kalau gagal:* MySQL / MariaDB memerlukan `mysqldump` dan `mysql` (atau `mariadb-dump` dan `mariadb`);
   PostgreSQL memerlukan `pg_dump` dan `psql` atau `pg_restore` di mesin yang Anda pilih. Pasang alat klien
   database Anda di sana. SQLite tidak memerlukan alat apa pun.

> Restore mengganti atau menimpa isi database. Buat backup dulu.

## Alat lainnya

- **ER diagram** (klik kanan database, schema, atau koneksi): tabel dengan kolomnya dan satu garis per foreign key.
  Seret tabel, perbesar/perkecil dengan **+** / **−**, **Auto layout**, **Fit**, simpan sebagai **SVG**.
- **Sessions** (klik kanan koneksi): siapa yang terhubung dan apa yang dijalankannya, dengan **Cancel query** dan
  **Kill**.
- **Users and privileges**: user (MySQL) atau role (PostgreSQL); buat, hapus, ganti password, **Grant…**,
  **Revoke…**, dan keanggotaan role. Setiap perubahan menampilkan perintahnya dulu.

## Terkait

- [Tutorial SSH](action:help.open:tutorial:ssh): simpan server yang dipakai untuk tunnel.
- [Backup](action:help.open:tutorial:backup): mencadangkan data yang disimpan Neximus.
- [Pemecahan masalah](action:help.open:tutorial:troubleshooting)
