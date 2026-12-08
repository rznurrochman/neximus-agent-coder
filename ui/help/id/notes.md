# Notes

Tulis catatan Markdown, global atau untuk satu agen, lalu kirim ke CLI agen, jadikan checklist sebagai todo, atau simpan catatan sebagai file seperti CLAUDE.md.

## Apa itu menu Notes

Menu **Notes** berisi semua catatan yang disimpan Neximus: **catatan global** (tidak terikat ke agen) dan catatan
setiap agen. Tab **Notes** di jendela agen menampilkan panel yang sama, hanya dengan catatan agen itu.

- Catatan ditulis dalam Markdown. Editor menyimpan sendiri sesaat setelah Anda berhenti mengetik.
- Catatan bisa disematkan (pin), diberi tag, dicari, dikunci (dienkripsi), diberi lampiran, dan punya versi lama.
- Catatan bisa diketikkan ke CLI agen yang sedang berjalan sebagai prompt.
- Menghapus agen tidak menghapus catatannya: catatan itu menjadi catatan global.

[Buka Notes](action:nav.notes)

## Bagian layar

| Bagian | Isinya |
|---|---|
| *Search notes…* (kiri atas) | Mencari judul, tag, dan isi |
| **+ New** | Membuat catatan baru |
| Daftar pemilik | **All notes**, **Global notes**, atau satu agen (masing-masing dengan jumlahnya) |
| Tombol tag | Tombol `#tag`: klik satu untuk hanya menampilkan catatan dengan tag itu |
| Daftar | Catatan, yang disematkan paling atas. Setiap kartu menunjukkan pemiliknya, kemajuan checklist (☑ 2/5), lampiran, gembok, dan file tujuan penulisannya |
| Kotak judul | Judul catatan (*Untitled* sampai Anda mengetik judul) dan statusnya: *Saved · 2 min ago*, *Unsaved…*, *Not saved* |
| Toolbar | **Edit**, **Split**, **Preview**, pin, gembok, tag, agen tujuan, **Send ▸**, **Paste**, **☑ Todos**, lampiran, **History**, **File**, **Delete** |

## Menulis catatan pertama

1. Buka menu **Notes** di rail.
   *Yang terlihat:* daftar di kiri dan, kalau belum ada yang dibuka, *Notes* dengan tombol **+ New note**.
2. Pilih pemilik catatan di daftar pemilik: **Global notes** untuk catatan Anda sendiri, atau sebuah agen.
3. Klik **+ New**.
   *Yang terlihat:* catatan bernama *Untitled*, dengan judulnya terpilih.
4. Ketik judul, lalu klik area teks di bawahnya.
5. Tulis dalam Markdown, misalnya:

```markdown
## Rencana halaman login
- [ ] tambah form
- [ ] cek aturan password
- [x] buat route
```

   *Yang terlihat:* *Saved · just now* di samping judul sesaat setelah Anda berhenti mengetik.
   *Kalau gagal:* *Not saved* (merah) berarti catatan tidak bisa ditulis. Coba lagi; kalau muncul banner bahwa catatan
   berubah di tempat lain, pilih **Load the saved note** atau **Keep mine**.

## Edit, Split, dan Preview

- **Edit** hanya menampilkan teks.
- **Split** menampilkan teks dan pratinjau berformat berdampingan (di jendela sempit, atas-bawah).
- **Preview** hanya menampilkan catatan berformat.

Di pratinjau, klik kotak centang baris `- [ ]` untuk mencentangnya. Teksnya ikut berubah.

## Pin, tag, dan pencarian

- Tombol pin menahan catatan di atas daftar. Klik lagi untuk melepasnya.
- Ketik tag di kotak *#tags, comma separated (Enter)*, misalnya `kerja, ide`, lalu tekan `Enter`. Satu catatan
  paling banyak punya 20 tag.
- Klik tombol tag di atas daftar untuk hanya menampilkan catatan itu. Klik lagi untuk menampilkan semua.
- Kotak pencarian menemukan catatan dari judul, tag, atau isinya.

## Mengirim catatan ke agen

Anda bisa mengetikkan catatan, atau hanya bagian yang dipilih, ke CLI agen yang sedang berjalan.

1. Jalankan agennya (nyalakan di Workspace).
2. Buka catatannya.
3. Untuk catatan global, pilih agen di daftar di samping **Send ▸**. Catatan milik agen selalu dikirim ke agen itu.
4. Opsional: pilih hanya baris yang ingin dikirim.
5. Klik **Send ▸**.
   *Yang terlihat:* pesan seperti *Sent the note to my-agent*, dan teksnya muncul di CLI agen, dikirim dengan Enter.
   *Kalau gagal:* kalau **Send ▸** berwarna abu-abu, agennya tidak berjalan. Tooltip-nya berbunyi *Switch the agent ON to send to it*.

**Paste** melakukan hal yang sama tanpa menekan Enter, jadi Anda bisa menambah kata-kata sendiri di CLI sebelum mengirim.

## Menjadikan checklist sebagai todo

1. Tulis baris checklist yang belum dicentang, misalnya `- [ ] tambah form`.
2. Klik **☑ Todos**.
   *Yang terlihat:* *2 todos added for my-agent*. Setiap baris terbuka menjadi todo agen, masing-masing sekali saja.
   *Kalau gagal:* *my-agent already has these todos* berarti semua baris sudah menjadi todo.

## Lampiran

1. Klik tombol penjepit kertas di toolbar, atau jatuhkan (drop) file ke catatan.
2. Pilih satu file atau lebih (paling besar 50 MB per file, paling banyak 100 per catatan).
   *Yang terlihat:* file-file itu di bawah catatan. Gambar ditampilkan kecil.
3. Klik lampiran untuk membukanya. Dialognya menawarkan **Insert link**, **Open with default app**, **Save a copy…**,
   **Delete**, dan **Close**.

**Insert link** menulis tautan ke dalam teks: `![nama](att:<id>)` untuk gambar (tampil di pratinjau), `[nama](att:<id>)`
untuk file lain. Lampiran tidak dienkripsi, juga di catatan yang dikunci.

## History (versi lama)

Neximus menyimpan satu versi catatan saat Anda mulai mengedit lagi setelah jeda (10 menit), sebelum pemulihan, sebelum
file dibaca, dan saat Anda mengklik **Save a version now**. Yang disimpan adalah 50 versi terbaru.

1. Klik **History** (menunjukkan jumlah versi, misalnya **History 4**).
2. Pilih satu versi di daftar untuk melihatnya.
3. Klik **Restore this version**.
   *Yang terlihat:* *Restored. What the note held before is kept in its history.*

## Menyimpan catatan sebagai file di folder agen

Hanya catatan milik agen yang bisa melakukan ini. Catatan ditulis ke sebuah file di folder agen setiap kali berubah,
sehingga agen bisa membacanya. Pakai `CLAUDE.md`, `AGENTS.md`, atau `GEMINI.md` untuk memberikannya ke agen sebagai instruksi.

1. Buka catatan milik agen (atau tab **Notes** di jendelanya).
2. Klik **File** di toolbar.
   *Yang terlihat:* dialog *Keep as a file*, dengan tombol cepat **NOTES.md**, **CLAUDE.md**, **AGENTS.md**,
   **GEMINI.md**, dan **docs/notes.md**.
3. Pilih nama atau ketik path di dalam folder agen.
4. Klik **Write the file**.
   *Yang terlihat:* *Written to CLAUDE.md*, dan tombol **File** menampilkan nama filenya.
   *Kalau gagal:* kalau file itu sudah berisi teks lain, sebuah banner menanyakan yang harus dilakukan. **Use the file**
   memuat isi file ke catatan. **Overwrite the file** menimpa file dengan catatan.

Untuk berhenti, buka dialog yang sama dan klik **Stop writing the file**. Filenya tetap ada di folder.

## Mengunci catatan

Catatan yang dikunci menyimpan teksnya terenkripsi dengan kunci yang sama seperti password tersimpan Anda. Isinya
tidak tampil di daftar dan tidak ikut pencarian.

1. Buka catatannya.
2. Klik tombol gembok.
   *Yang terlihat:* *Locked: the text is kept encrypted. Attachments are not encrypted.*
3. Nanti, buka catatan dan klik **Show the note** untuk membacanya.
4. Untuk membuka kuncinya seterusnya, tampilkan catatan, lalu klik tombol gembok lagi.

Catatan yang dikunci tidak pernah ditulis ke file. Backup hanya membawa teks catatan terkunci kalau backup itu memakai
passphrase ([Backup dan restore](action:help.open:tutorial:backup)).

## Menghapus catatan

1. Klik **Delete**.
2. Klik **Sure? Delete** untuk memastikan.
   *Yang terlihat:* *Note deleted*.

## Terkait

- [Backup dan restore](action:help.open:tutorial:backup): catatan, lampiran, dan riwayatnya ikut di setiap backup.
- [Jendela agen](action:help.open:tutorial:agent-window): tab **Notes** milik agen.
