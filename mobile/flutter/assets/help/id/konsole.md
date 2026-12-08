# Konsole

Buka shell, CLI agen, atau program terminal apa pun di komputer ini dalam sebuah tab, tanpa menjadikannya agen.

## Apa itu Konsole

Menu **Konsole** adalah kumpulan tab terminal di dalam Neximus. Setiap tab menjalankan satu program di satu folder:
shell (Bash, Zsh, fish, sh, PowerShell 7), CLI agen (Claude Code, Codex, Gemini, OpenCode, agy, serta Aider, Qwen
Code, Copilot CLI, Cursor Agent, Crush, Amp, Goose, Kiro CLI kalau terpasang), REPL atau program terminal
(`btop`, `lazygit`, `nvim`, `psql`, ...), atau baris perintah Anda sendiri.

- Tab tetap berjalan saat Anda pindah ke menu lain.
- Programnya berhenti saat Neximus ditutup. Tabnya tetap tersimpan: setelah Neximus dibuka lagi, tab menampilkan
  *Not running* dan tombol **Restart**.
- Tab Konsole bukan agen: tidak ada robot, pencarian riwayat, atau todo. Untuk itu, tambahkan foldernya sebagai agen
  ([Agen pertama](action:help.open:tutorial:first-agent)).

[Buka Konsole](action:nav.konsole)

## Bagian layar

| Bagian | Isinya |
|---|---|
| **CLIs on this machine** (kiri) | Program yang ditemukan Neximus, dalam kelompok: **Favorites**, **Shells**, **Agent CLIs**, **Tools** (Languages, Databases, System, Files, Editors, Dev tools) dan **Other** (**Custom command...**) |
| Kotak pencarian | Menyaring daftar: ketik `py`, `git`, `sql`... |
| Deretan tab (atas) | Satu tab per program. Warna titik menunjukkan kelompoknya: **●** program berjalan, **○** tidak berjalan |
| **+ New** | Membuka dialog *New Konsole tab* |
| Tombol split | Menampilkan dua tab berdampingan |
| **?** | Menampilkan daftar pintasan keyboard |
| Kepala panel | Nama tab, status dan perintahnya, tema terminal, **Restart**, **Stop** / **Start**, maksimalkan, dan **⋯** (lainnya) |

Di jendela yang sempit (lebar di bawah 900 piksel) daftar di kiri disembunyikan. Klik **CLIs** di kiri deretan tab
untuk menampilkannya, dan **×** di atas daftar untuk menyembunyikannya lagi.

## Membuka tab dengan sekali klik

1. Buka menu **Konsole** di rail.
   *Yang terlihat:* daftar **CLIs on this machine** beserta jumlahnya, dan di kanan *No tab open*.
2. Tunggu sebentar selagi Neximus mencari program yang terpasang (*Looking for CLIs on this machine...*).
   *Yang terlihat:* kelompok-kelompoknya terisi. Shell bawaan diberi tanda **default**.
3. Klik sebuah program, misalnya **Bash**.
   *Yang terlihat:* tab baru yang menjalankannya di folder home Anda (`~`).

*Kalau gagal:* kalau program yang sudah Anda pasang tidak muncul, klik tombol **↻** di atas daftar (*Look for
installed CLIs again*). Neximus mencari seperti login shell, jadi program harus ada di `PATH` dari `~/.profile`
(atau `~/.bash_profile`, `~/.zprofile`). Program yang dipasang dengan nvm atau di `~/.local/bin` ditemukan kalau
login shell Anda menyiapkannya.

## Membuka tab dengan folder, argumen, dan nama

1. Klik **+ New** (atau tekan `Ctrl+Shift+T`), atau klik **⋯** di samping program di daftar.
   *Yang terlihat:* dialog **New Konsole tab**.
2. Pilih programnya di **CLI**. Baris di bawahnya menunjukkan lokasi program itu.
3. Pilih **Other: Custom command...** untuk menjalankan baris perintah apa saja, lalu ketik di **Command**, misalnya
   `npm run dev` atau `tail -f /var/log/syslog`. Perintah dijalankan di shell bawaan Anda, jadi pipe dan `&&` bisa
   dipakai.
4. Isi **Arguments (optional)** kalau programnya butuh argumen.
5. Tentukan **Folder**: ketik path, pilih dari daftar di bawahnya (folder home dan folder agen-agen Anda), atau klik
   **Browse...**.
6. Opsional: **Tab name** dan **Theme** (*Default (Settings)*, *Auto (follow app)* atau skema warna).
7. Centang **Keep a shell open after the CLI exits** kalau Anda ingin tetap mendapat prompt setelah programnya
   selesai.
8. Centang **Also save as a favorite** untuk menyimpan pengaturan ini sebagai profil.
9. Klik **Open**.
   *Yang terlihat:* tab baru yang menjalankan program itu di folder tersebut.

*Kalau gagal:* *Folder does not exist* berarti path-nya salah: perbaiki atau pakai **Browse...**. *Type the command
to run.* berarti **Command** masih kosong untuk custom command.

## Favorit

Favorit menyimpan program beserta argumen, folder, nama, dan temanya, sehingga bisa dibuka dengan sekali klik.

1. Simpan favorit dengan salah satu cara berikut:
   - centang **Also save as a favorite** di dialog *New Konsole tab*;
   - di sebuah tab, klik **⋯** (atau klik kanan tabnya) lalu pilih **Save as favorite**;
   - klik **+** di samping **Favorites** di daftar.
   *Yang terlihat:* notifikasi *Saved "..." to Favorites.* dan profilnya di bagian atas daftar.
2. Klik favorit untuk membukanya di tab baru.
3. Klik ikon pensil untuk mengubahnya.
4. Klik tombol hapus untuk menghapusnya, lalu klik sekali lagi dalam beberapa detik untuk memastikan.

## Bekerja dengan tab

- **Pindah tab:** klik tabnya, atau pakai `Ctrl+Tab` / `Ctrl+Shift+Tab`, `Ctrl+Shift+→` / `Ctrl+Shift+←`, atau
  `Alt+1` ... `Alt+9`.
- **Ganti nama:** klik dua kali tabnya, atau **⋯ > Rename**.
- **Ubah urutan:** seret tab di sepanjang deretan, atau **⋯ > Move left** / **Move right**.
- **Tutup:** klik **×** di tab, klik tengah tabnya, atau tekan `Ctrl+Shift+W`. Kalau programnya masih berjalan,
  klik pertama mengubah **×** menjadi **?** dan menampilkan *"..." is still running: close again to end it.* Klik
  sekali lagi dalam beberapa detik untuk menutup tab dan menghentikan programnya. **⋯ > Close tab** langsung
  menutup.
- **Jalankan ulang:** **Restart** di kepala panel, atau `Ctrl+Shift+R`.
- **Stop / Start:** tombol **Stop** menghentikan program tapi tabnya tetap ada; **Start** menjalankannya lagi.
- **Ubah pengaturan:** **⋯ > Edit (folder, arguments, theme)...** membuka *Tab settings*. **Save** menyimpan
  perubahan untuk start berikutnya; **Save & restart** langsung menerapkannya.
- **Gandakan:** **⋯ > Duplicate** membuka program dan folder yang sama di tab baru.
- **Salin output:** **⋯ > Copy output** menyalin teks yang dicetak tab itu.
  *Yang terlihat:* *Copied N lines.*
- **Tema:** daftar di kepala panel mengganti warna tab ini saja.
- **Maksimalkan:** tombol perbesar di kepala panel menyembunyikan daftar dan panel lainnya; klik lagi untuk
  mengembalikan.

Saat program selesai, bilah di bawah terminal menulis *The program ended.* (atau kode keluarnya) dengan tombol
**Restart** dan **Close tab**.

## Membagi menjadi dua panel

1. Klik tombol split di samping **+ New**, atau tekan `Ctrl+Shift+D`.
   *Yang terlihat:* dua panel. Panel kedua menulis *Empty pane* sampai Anda memberinya tab.
2. Klik di dalam sebuah panel untuk menjadikannya panel aktif. Tab yang Anda klik, dan tab baru, terbuka di panel
   aktif.
3. Klik sebuah tab di deretan untuk menampilkannya di panel aktif, atau pakai **⋯ > Show in the right pane** /
   **Show in the left pane**.
4. Tekan `Ctrl+Shift+O` untuk pindah ke panel lainnya.
5. Seret garis di antara panel untuk mengubah ukurannya.
6. Klik tombol split lagi (atau `Ctrl+Shift+D`) untuk kembali ke satu panel.

Di jendela yang sempit, kedua panel ditampilkan atas-bawah.

## Salin dan tempel

- Memilih teks dengan mouse langsung menyalinnya.
- `Ctrl+Shift+C` menyalin pilihan, `Ctrl+Shift+V` menempel.
- `Shift+PageUp` / `Shift+PageDown` menggulir output ke belakang.

## Pintasan keyboard

| Tombol | Fungsi |
|---|---|
| `Ctrl+Shift+T` / `Alt+Shift+T` | Tab baru |
| `Ctrl+Shift+W` / `Alt+Shift+W` | Tutup tab |
| `Ctrl+Shift+→` / `Ctrl+Tab` | Tab berikutnya |
| `Ctrl+Shift+←` / `Ctrl+Shift+Tab` | Tab sebelumnya |
| `Alt+1` ... `Alt+9` | Ke tab 1-9 |
| `Ctrl+Shift+D` | Split / batalkan split |
| `Ctrl+Shift+O` | Panel lainnya |
| `Ctrl+Shift+R` | Jalankan ulang program |
| `Ctrl+Shift+C` / `Ctrl+Shift+V` | Salin / tempel di terminal |

Tombol **?** di toolbar Konsole menampilkan daftar yang sama. Semua pintasan aplikasi ada di
[Pintasan keyboard](action:help.open:tutorial:shortcuts).

## Tips

- Font terminal dan tema terminal bawaan diatur di **Settings** ([Tema](action:help.open:tutorial:themes)).
- Tab dan favorit ikut tersimpan di backup ([Backup](action:help.open:tutorial:backup)).
- Untuk membuka terminal di server, pakai [menu SSH](action:help.open:tutorial:ssh).
