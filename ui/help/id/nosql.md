# Redis & MongoDB

Hubungkan ke server Redis dan MongoDB, jelajahi key dan dokumen, jalankan perintah dan query, pantau server, serta
impor atau ekspor data.

## Apa yang dilakukan menu ini

Menu **Redis & MongoDB** adalah klien untuk kedua server, sudah ada di dalam Neximus (tidak perlu `redis-cli` atau
`mongosh`). Di kiri, di bawah **Connections**, ada koneksi yang Anda simpan; koneksi yang terhubung menampilkan
database-nya (Redis: `db0`, `db1`, ...; MongoDB: database dan, di bawahnya, koleksi beserta jumlah dokumennya). Di
kanan, koneksi yang Anda pilih punya empat tab: **Browser**, **Console**, **Monitor**, dan **Import / Export**.

[Buka Redis & MongoDB](action:nav.nosql)

## Menambah koneksi

1. Buka menu **Redis & MongoDB**.
2. Klik **+ Connection** (di atas panel kiri, atau **+ New connection** di bilah atas).
   *Yang Anda lihat:* dialog **Add connection**.
3. Pilih **Server**: Redis atau MongoDB.
4. Pada **Connect with**, pilih:
   - **Host and port**: host, port (Redis 6379, MongoDB 27017), user (opsional), serta indeks database Redis atau
     database bawaan MongoDB; atau
   - **Connection string (URL)**: tempel `redis://user@host:6379/0`, `rediss://host:6380` (TLS),
     `mongodb://user@host1,host2/app?replicaSet=rs0` atau `mongodb+srv://user@cluster0.example.net/app`.
5. Ketik **Password**. Dengan **Save the password** aktif, password disimpan terenkripsi untuk user Anda di mesin
   ini; jika tidak aktif, password ditanyakan setiap kali terhubung. Password yang tertulis di dalam connection
   string dipindahkan ke kolom password, sehingga string yang disimpan tidak pernah memuatnya.
6. **Encrypt the connection (TLS)**: aktifkan untuk server yang memerlukan TLS (biasanya layanan cloud).
   Sertifikat CA, sertifikat klien, dan kuncinya (file PEM) bersifat opsional; **Do not check the server's
   certificate** hanya untuk server uji dengan sertifikat self-signed.
7. **Reach it through an SSH tunnel**: pilih salah satu server SSH yang disimpan di menu SSH (dan, jika perlu,
   jump server). Host lalu dilihat dari server SSH itu: server di mesin SSH itu sendiri adalah `127.0.0.1`.
8. **Kind of data**: Production selalu bertanya sebelum setiap perubahan; **Read-only** menolak semua perubahan.
9. Klik **Test connection**. *Yang Anda lihat:* "Connected: Redis 7.2.4" (atau "MongoDB 7.0.5"), atau alasan
   kegagalannya.
10. Klik **Add connection**.

> Opsi MongoDB dibaca dari connection string: `authSource`, `authMechanism` (SCRAM-SHA-256, SCRAM-SHA-1, PLAIN,
> MONGODB-X509), `tls`, `tlsCAFile`, `tlsCertificateKeyFile`, `tlsAllowInvalidCertificates`, `replicaSet`,
> `directConnection`, `appName`. Dengan beberapa host (atau `mongodb+srv://`), Neximus mencari primary; jika tidak
> ada, Neximus membaca dari secondary. Diperlukan MongoDB 3.6 atau lebih baru.

## Menghubungkan

Klik dua kali sebuah koneksi (atau pilih lalu klik **Connect**). Host key SSH yang belum dikenal ditampilkan
dulu untuk Anda percayai. *Yang Anda lihat:* titiknya menjadi penuh (●), versi server di header, dan
database di bawah koneksi. **Disconnect** menutupnya (beserta tunnel-nya). Klik kanan koneksi untuk Edit,
Duplicate, Copy address, dan Delete.

## Browser: Redis

- Pilih database di daftar (database kosong disembunyikan; klik kanan › **Open database…** membuka indeks mana pun).
- Ketik **pattern** (`*`, `user:*`, `session:??:*`) dan pilih **type** bila perlu, lalu **Scan**. Key dicari
  dengan `SCAN`, halaman demi halaman: server tidak pernah terblokir. **Load more** melanjutkan pencarian.
- Key dikelompokkan dalam folder berdasarkan `:`. Setiap key menampilkan tipe, TTL, dan memorinya. Klik kanan
  folder untuk memindai folder itu saja atau menghapus key yang sudah dimuat di dalamnya.
- Klik sebuah key untuk melihat nilainya:
  - **string**: sebagai teks, atau **JSON (pretty)** jika isinya JSON; ubah lalu **Save** (TTL tetap);
  - **hash**, **list**, **set**, **sorted set**, **stream**: tabel, 200 item sekaligus (**Load more**); tambah,
    ubah, dan hapus item (entri stream bisa ditambah dan dihapus).
- **Rename…**, **TTL…** (kosong menghapus TTL), dan **Delete…** berlaku untuk key; **+ Key** membuat key tipe apa pun.

## Browser: MongoDB

- Pilih database: koleksinya tampil sebagai kartu dengan jumlah dokumennya; **+ Collection…** membuat koleksi
  (dengan opsi seperti `{ capped: true, size: 1048576 }`), ikon tempat sampah menghapusnya (Anda mengetik
  namanya untuk konfirmasi).
- Pilih koleksi: dokumennya tampil, 50 sekaligus.
  - **Filter**, **Projection**, dan **Sort** memakai sintaks shell: `{ status: 'A', qty: { $gt: 10 } }`,
    `{ name: 1 }`, `{ _id: -1 }`. Extended JSON juga bisa: `{ "_id": { "$oid": "..." } }`, begitu pula
    `ObjectId("...")`, `ISODate("...")`, `NumberLong(1)`, `/regex/i`.
  - **‹ ›** berpindah halaman; total hasil filter tampil di sebelahnya.
  - **Table** menampilkan field tingkat atas sebagai kolom; **JSON** menampilkan daftar dengan dokumen terpilih
    di sebelahnya.
  - **+ Insert…** menambah satu atau beberapa dokumen (array, atau satu per baris). **Edit…** mengganti dokumen
    terpilih berdasarkan `_id`-nya. **Delete…** menghapus dokumen yang dipilih.
- Tab **Indexes** menampilkan daftar index (key, unique, sparse, TTL, partial filter), membuat index dengan
  **+ Create index…**, dan menghapusnya.

## Console

- **Redis**: ketik baris perintah lalu tekan Enter: `GET user:1`, `HSET h f "a value"`, `SCAN 0 MATCH user:*`.
  Beri tanda kutip pada argumen yang berisi spasi; `\n` dan `\xHH` berlaku di dalam kutip ganda. Beberapa baris
  dijalankan berurutan. Console punya koneksi sendiri: `SELECT` dan `MULTI` / `EXEC` tetap di sana. `SUBSCRIBE`
  dan `MONITOR` tidak dijalankan di sini (gunakan redis-cli di menu Konsole).
- **MongoDB**: ketik pernyataan lalu tekan Ctrl+Enter: `db.users.find({ age: { $gt: 30 } }).sort({ name: 1 }).limit(20)`,
  `db.orders.aggregate([...])`, `countDocuments`, `distinct`, `insertOne`, `insertMany`, `updateOne`,
  `updateMany`, `replaceOne`, `deleteOne`, `deleteMany`, `createIndex`, `getIndexes`, `drop`,
  `db.runCommand({ ... })`, `db.adminCommand({ ... })`, `show dbs`, `show collections`, `use shop`.
  Paling banyak 200 dokumen yang ditampilkan: tambahkan `.limit()` atau filter agar lebih terarah.
- Balasan tampil sebagai **Tree**, **Table**, atau **Text** (seperti tampilan redis-cli / mongosh).
- **History** menyimpan perintah yang Anda jalankan per koneksi (hanya di mesin ini); pilih satu baris untuk
  mengetiknya lagi.

## Monitor

Selama tab ini terbuka, data diperbarui setiap 2 detik (5, 10, 30, atau dijeda), lewat koneksi tersendiri.

- **Redis**: versi dan role, uptime, operasi per detik, memori (terpakai, puncak, maksimum, fragmentasi), klien,
  hit rate, jaringan, jumlah key; keyspace per database, **slow log** (dengan Reset…) dan **clients** (dengan
  Kill client…).
- **MongoDB**: versi, uptime, operasi per detik (per jenis), koneksi, memori resident, jaringan, dan **operasi
  yang sedang berjalan** (dengan Kill operation…).

Garis kecil di bawah beberapa angka menunjukkan beberapa menit terakhir.

## Import / Export

- **Redis**: **Export to file…** menulis key yang cocok dengan pattern ke file JSON (nama, tipe, TTL, dan nilai
  setiap key; teks biner sebagai `{"$base64": "..."}`). **Import from file…** membaca file itu kembali, melewati
  atau (jika kotaknya dicentang) mengganti key yang sudah ada.
- **MongoDB**: **Export to file…** menulis sebuah koleksi, atau hasil filter, sebagai array JSON atau satu
  dokumen per baris, dalam extended JSON relaxed atau canonical (format mongoexport / mongoimport).
  **Import from file…** memasukkan dokumen ke sebuah koleksi (nama baru akan membuatnya); dokumen yang `_id`-nya
  sudah ada akan gagal, atau diganti dengan **Replace them (upsert by _id)**; **Drop the collection first**
  mengosongkan koleksi lebih dulu.

Pekerjaan panjang menampilkan kemajuannya dan bisa dihentikan.

## Perlu diketahui

- Koneksi production bertanya sebelum setiap perubahan; koneksi read-only menolaknya.
- Koneksi yang disimpan masuk ke grup **connections** pada Sync; password tetap terenkripsi. Riwayat console
  tidak disinkronkan.
- Koneksi yang terputus dibuka lagi saat dipakai berikutnya.

## Pemecahan masalah

| Yang Anda lihat | Yang perlu dilakukan |
|---|---|
| `Cannot connect to host:port` | Periksa host dan port, serta pastikan server mendengarkan di sana (tunnel memerlukan alamat seperti yang dilihat server SSH). |
| `This server needs a password` / `WRONGPASS` | Edit koneksi dan ketik password-nya (serta user ACL untuk Redis 6+). |
| `Authentication failed` (MongoDB) | Periksa user, password, dan `authSource` (user biasanya ada di `admin`). |
| `TLS ... failed` | Aktifkan TLS untuk server cloud; berikan file CA untuk CA privat; untuk server uji self-signed centang "Do not check". |
| `Cannot look up the SRV records` | `mongodb+srv://` memerlukan DNS: periksa namanya, atau gunakan string `mongodb://` dengan daftar host. |
| `opcode 1` / kesalahan versi | MongoDB sebelum 3.6 tidak didukung. |
