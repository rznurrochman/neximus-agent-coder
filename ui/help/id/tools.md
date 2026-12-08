# Tools

Untuk satu proyek: port yang mendengarkan di komputer ini, task proyek (test, build) di terminal, klien HTTP, dan file .env dengan vault terenkripsi.

## Apa itu menu Tools

Menu **Tools** bekerja pada satu folder proyek sekaligus. Pilih foldernya di daftar **Project** di atas: folder salah
satu agen, atau **Choose a folder…** untuk folder lain. Menu ini punya empat tab:

| Tab | Fungsinya |
|---|---|
| **Ports** | Port yang mendengarkan di komputer ini, program di baliknya, buka / salin URL-nya, hentikan programnya |
| **Tasks** | Script yang didefinisikan proyek (npm, cargo, make...), dijalankan di terminal, beserta riwayat run terbaru |
| **HTTP** | Mengirim request HTTP, menyimpannya per proyek, mengisi `{{NAME}}` dari `.env` dan vault |
| **.env** | Membaca dan mengedit file `.env` proyek; menyimpan rahasia di vault terenkripsi |

Tombol folder di samping daftar membuka proyek di file manager. Tombol **↻** membaca semuanya lagi.

[Buka Tools](action:nav.tools)

## Ports

1. Pilih proyek di atas.
2. Buka tab **Ports**.
   *Yang terlihat:* satu kartu per port yang mendengarkan: `:3000`, protokolnya (`tcp`), alamat, program, pid dan
   user-nya, baris perintahnya, dan foldernya. Port milik proyek ini bertanda **● this project**.
3. Persempit daftarnya:
   - *Filter: port, program, folder…* menyaring berdasarkan teks.
   - **Only this project** hanya menampilkan port yang programnya berjalan di folder proyek.
   - **UDP** menambahkan socket UDP.

Tombol di setiap kartu:

- **Open** membuka `http://localhost:<port>` di browser (hanya TCP). **URL** menyalinnya.
- **Process** menampilkan baris perintah lengkap dan pohon prosesnya. **Copy command line** menyalinnya.
- **Stop** mengirim SIGTERM ke program. Kalau sesaat kemudian program masih berjalan, Neximus menanyakan apakah perlu
  mengirim SIGKILL.

*Kalau gagal:* kartu bertuliskan *process hidden* milik user lain. Linux tidak memperlihatkan siapa yang memegang port
itu, jadi tidak bisa dihentikan dari sini. Neximus sendiri tidak bisa dihentikan dari tab ini.

## Tasks

Neximus menemukan task yang didefinisikan proyek di `package.json`, `Cargo.toml`, `Makefile`, `justfile`,
`composer.json`, `deno.json`, `pyproject.toml` / pytest, `go.mod`, Gradle, Maven, dan `compose.yaml`.

1. Buka tab **Tasks**.
   *Yang terlihat:* satu kartu per sumber (misalnya *package.json*) dengan satu tombol per task.
2. Klik sebuah task, misalnya **test**.
   *Yang terlihat:* task berjalan di terminal di bawah, di login shell Anda, di folder proyek. Baris pertama
   menunjukkan perintah dan foldernya.
3. Lihat hasilnya. **Stop** menghentikan task (dan yang dijalankannya), **Run again** mengulanginya, dan tombol salin
   menyalin output-nya.
4. **Recent runs** mendaftar run sebelumnya dengan tanda berhasil atau gagal. **Show** menampilkan output-nya lagi
   (12 terakhir disimpan di memori), tombol **↻** menjalankannya lagi, dan **Clear** melupakan run proyek ini.

Untuk menjalankan perintah lain, klik **Run a command…** dan ketik baris perintahnya.

*Kalau gagal:* *No tasks found here* berarti tidak ada satu pun file di atas di folder itu. Pakai **Run a command…**.
Task yang tidak menemukan program (`npm: command not found`) butuh program itu ada di `PATH` login shell Anda
(lihat [Pemecahan masalah](action:help.open:tutorial:troubleshooting)).

Nilai-nilai di vault proyek (di bawah) diberikan ke setiap task sebagai variabel lingkungan (environment variable).

## HTTP

1. Buka tab **HTTP**.
2. Pilih metodenya (**GET**, **POST**, **PUT**, **PATCH**, **DELETE**, **HEAD**, **OPTIONS**).
3. Ketik URL, misalnya `http://localhost:3000/api/users`.
4. Opsional: tulis **Body** (JSON, form, atau teks) dan **Headers**, satu per baris:

```text
Content-Type: application/json
Authorization: Bearer {{TOKEN}}
```

5. Klik **Send**.
   *Yang terlihat:* status (hijau untuk 2xx, merah untuk 4xx / 5xx), waktu dan ukuran, **Response** (JSON dirapikan),
   dan **Headers**-nya.
   *Kalau gagal:* *Error* dengan pesan berarti tidak ada jawaban: pastikan server berjalan (tab **Ports**) dan URL-nya benar.

Pilihan:

- **Follow redirects** (aktif secara bawaan) mengikuti jawaban 3xx.
- **Accept any certificate** tetap mengirim ke server HTTPS dengan sertifikat self-signed.
- `{{NAME}}` di URL, header, atau body diganti dengan nilai `NAME` dari `.env`, `.env.local`, atau vault. Baris di
  samping pilihan menunjukkan berapa nilai yang ditemukan.

Menyimpan request: ketik nama di *Name to save it under* lalu klik **Save**. Request tersimpan per proyek dan muncul di
daftar kiri atas. **New** memulai request kosong, tombol tempat sampah menghapus yang tersimpan, dan **Copy as curl**
menyalin perintah `curl` dengan nilai `.env` sudah terisi. **Copy body** menyalin respons.

## .env dan vault terenkripsi

### File .env

1. Buka tab **.env**.
   *Yang terlihat:* file `.env` proyek (pilih file `.env.*` lain di daftar) dengan satu baris per key. Nilainya disembunyikan.
2. Pakai tombol di setiap baris: mata menampilkan atau menyembunyikan nilai, salin menyalinnya, pensil mengeditnya,
   gembok menyalinnya ke vault, tempat sampah menghapus key.
3. **Add key** menambah key ke file yang ditampilkan (komentar dan urutan tetap). Key terdiri dari huruf, angka, `_`
   `.` atau `-`, dan tidak diawali angka.
4. **Show all** menampilkan semua nilai. **New file…** membuat `.env`, `.env.local`, atau file `.env.*` lain. Tombol
   terakhir membuka file dengan aplikasi bawaan.

*Kalau gagal:* baris merah *.env is not in .gitignore: its values could be committed and pushed* berarti git akan ikut
meng-commit file itu. Klik **Add to .gitignore**.

### Vault terenkripsi

Vault menyimpan rahasia untuk sebuah folder di dalam Neximus, terenkripsi dengan kunci di
`~/.config/neximus/secret.key`. Isinya tidak pernah ditulis ke dalam proyek.

1. Di bawah **Encrypted vault**, klik **Add secret**.
2. Ketik key (misalnya `OPENAI_API_KEY`) dan nilainya.
3. Klik **Save**.
   *Yang terlihat:* key dengan gembok di daftar vault.

Tempat nilai vault dipakai:

- setiap task di tab **Tasks** menerimanya sebagai variabel lingkungan;
- tab **HTTP** mengisi `{{NAME}}` dengannya;
- agen yang foldernya adalah proyek ini menerimanya di environment saat dijalankan.

> Vault, request HTTP yang tersimpan, dan riwayat task tidak ikut di file `.nxbackup`
> ([Backup dan restore](action:help.open:tutorial:backup)). Simpan salinan rahasia Anda di tempat aman. Di komputer
> lain, vault hanya bisa dibuka dengan `secret.key` yang sama.
