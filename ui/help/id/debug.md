# Debug

Debug program dengan breakpoint, lihat variabel dan call stack-nya, ikuti beberapa log dalam satu tampilan, dan minta agen menjelaskan error.

## Apa itu menu Debug

Menu **Debug** punya dua tab:

| Tab | Fungsinya |
|---|---|
| **Debugger** | Menjalankan program di bawah debugger (Debug Adapter Protocol): breakpoint, langkah, thread, call stack, variabel, watch dan konsol |
| **Logs** | Menggabungkan file, journal, kontainer Docker, output agen dan perintah dalam satu tampilan yang urut menurut waktu |

Kedua tab punya tombol **Ask agent**: tombol ini mengetikkan error, stack trace atau baris log ke CLI agen yang Anda
pilih.

[Buka Debug](action:nav.debug)

## Debugger yang didukung

Neximus bicara dengan debugger berikut. Masing-masing dicari di mesin ini saat sesi dimulai:

| Debugger | Bahasa | Type di launch.json | Cara pasang |
|---|---|---|---|
| GDB (gdb 14 ke atas, `gdb -i dap`) | C, C++, Rust, Go | `cppdbg`, `gdb` | paket `gdb` |
| LLDB (`lldb-dap` atau `lldb-vscode`) | C, C++, Rust, Swift | `lldb`, `cppdbg` dengan `"MIMode": "lldb"` | paket `lldb` |
| debugpy | Python | `debugpy`, `python` | `pip install debugpy` di `.venv` proyek, atau paket `python-debugpy` |
| Delve (`dlv dap`) | Go | `go` | paket `delve`, atau `go install github.com/go-delve/delve/cmd/dlv@latest` |
| js-debug | JavaScript, TypeScript (Node.js) | `node`, `pwa-node` | ekstrak `js-debug-dap-<versi>.tar.gz` (rilis github.com/microsoft/vscode-js-debug) ke `~/.local/share/js-debug` |

Kalau salah satunya belum ada, sebuah kartu di atas panel memberi tahu, dengan tombol
[pemeriksa dependensi](action:help.open:deps) untuk memasangnya. **⚙ → Debuggers on this machine…** menampilkan yang
ditemukan.

Untuk Python, python dari virtualenv proyek (`.venv`, `venv` atau `env`) dipakai kalau ada; isi `"python"` di
konfigurasi untuk memilih yang lain.

## Memulai sesi

1. Pilih **proyek** di atas: folder agen-agen Anda ada di daftar, tombol folder membuka folder lain.
2. Pilih **konfigurasi**. Daftarnya berisi konfigurasi dari `.vscode/launch.json` proyek, lalu saran yang dibuat dari
   isi proyek (*Python: current file*, *Rust: target/debug/…*, *Go: package*…), bertanda *(suggested)*.
3. Klik **▶ Start** (atau tekan **F5** di panel sumber).
   *Yang terlihat:* status menjadi *running*; output program muncul di **Console**.
4. Saat program sampai di breakpoint, program berhenti:
   - barisnya disorot di panel sumber;
   - **Stack** menampilkan thread dan call stack: klik sebuah frame untuk melihat baris dan variabelnya;
   - **Variables** menampilkan scope (Arguments, Locals…); klik **▸** untuk membuka struct atau array;
   - **Watch** menampilkan ekspresi Anda, dihitung di frame yang dipilih.
5. Kendalikan program dengan tombol: **Continue** (F5), **Pause** (F6), **Over** (F10), **Into** (F11), **Out**
   (Shift+F11), **Restart** dan **Stop**. Stop mengakhiri program yang dijalankan; program yang di-attach tetap jalan.

## Breakpoint

- Buka file: ketik namanya di **Go to file…** di atas panel sumber, klik sebuah frame di stack, atau sebuah breakpoint.
- **Klik nomor baris** untuk memasang breakpoint, klik lagi untuk menghapusnya. **F9** melakukan hal yang sama pada
  baris yang dipilih.
- **Klik kanan** nomor baris untuk pilihan lain: **Condition…** (berhenti hanya kalau `i == 2`), **Hit count…**,
  **Log message…** (logpoint: mencetak tanpa berhenti), nonaktifkan / aktifkan.
- Tanda di gutter: ● breakpoint, ◉ dengan kondisi, ◆ logpoint, ◌ belum terpasang (debugger belum bisa menempatkannya),
  ● abu-abu nonaktif.
- Tab **Breakpoints** menampilkan semuanya: titiknya menyalakan / mematikan, pensil mengedit, ✕ menghapus. Saat sesi
  berjalan, filter exception dari debugger (C++ *throw*, Python *uncaught*…) ada di atas: klik untuk menyalakan atau
  mematikannya.

Breakpoint dan watch disimpan per proyek dan kembali lagi lain kali.

## Variabel, watch dan konsol

- **Klik ganda sebuah nilai** di Variables untuk mengubahnya (kalau debugger mengizinkan). Klik kanan menyalin nilainya.
- **Watch**: ketik ekspresi lalu tekan Enter. Klik ganda untuk mengedit, ✕ untuk menghapus.
- **Console**: output program dan debugger. Ketik ekspresi di kotak di bawahnya lalu Enter untuk menghitungnya di frame
  yang dipilih. Dengan GDB kotak ini juga menjalankan perintah GDB (`info frame`, `bt`); ekspresi yang bukan perintah
  GDB dihitung sebagai ekspresi.

## launch.json

Konfigurasi dibaca dari `.vscode/launch.json`, termasuk komentar dan koma di akhir, jadi file yang Anda pakai di
VS Code juga jalan di sini. Variabel berikut diisi: `${workspaceFolder}`, `${workspaceFolderBasename}`, `${file}`
(file yang terbuka di panel sumber), `${fileBasename}`, `${fileBasenameNoExtension}`, `${fileDirname}`,
`${fileExtname}`, `${relativeFile}`, `${lineNumber}`, `${env:NAMA}`, `${userHome}`. `${command:pickProcess}` membuka
daftar proses Anda. Blok `"linux"` menimpa kunci konfigurasi. `preLaunchTask` berupa task shell atau process di
`.vscode/tasks.json` dijalankan lebih dulu (outputnya ke konsol; sesi baru dimulai kalau task itu berhasil).

**⚙** di samping konfigurasi:

- **New configuration…**: formulir (jenis, nama, program, argumen, folder, environment, berhenti di awal) yang disimpan
  ke `launch.json`. Isi file lainnya dan komentarnya tetap.
- **Edit this configuration (JSON)…**: konfigurasi sebagai JSON, untuk semua kunci yang dikenal debugger.
- **Save this suggestion to launch.json**, **Reload launch.json**.

## Attach

**Attach…** menyambung ke sesuatu yang sudah berjalan:

- proses lokal, dengan GDB, LLDB, debugpy atau Delve: pilih di daftar (saring dengan nama atau pid). Attach ke proses
  yang tidak dijalankan Neximus bisa butuh `kernel.yama.ptrace_scope = 0`;
- **gdbserver** (`host:port`), **server debugpy** yang dijalankan dengan `python -m debugpy --listen 5678 app.py`, atau
  **inspector Node.js** (`node --inspect`).

## Log

1. Buka tab **Logs** lalu klik **+ Source**:
   - **File…**: diikuti seperti `tail -F` (juga setelah dirotasi atau dikosongkan);
   - **Journal of this user…** / **Journal of the system…**: semua unit atau satu unit (`journalctl -f -o json`).
     Journal sistem butuh user Anda di grup `systemd-journal` atau `adm`;
   - **Docker container…**: `docker logs -f --timestamps` dari kontainer yang berjalan (tidak ada yang diubah);
   - **Agent output…**: yang dicetak CLI sebuah agen (rekaman sesinya), juga setelah agen dijalankan ulang;
   - **Command…**: perintah apa saja yang outputnya ingin diikuti, misalnya `kubectl logs -f deploy/web`.
2. Baris dari semua sumber digabung menurut waktunya (waktu yang tertulis di baris, atau dari journal / Docker). Tiap
   sumber punya warna: garis di kiri baris dan namanya. Klik nama sumber di atas daftar untuk menyembunyikan atau
   menampilkannya, ✕ untuk berhenti mengikutinya. Sumber-sumber kembali saat menu dibuka lagi.
3. Saring: kotak **Error / Warn / Info / Debug** (level dibaca dari tiap baris), kotak teks (dengan **Regex** untuk
   regular expression).
4. **Follow** menjaga baris terbaru tetap terlihat; **Pause** membekukan tampilan sementara baris tetap dikumpulkan;
   tombol tong sampah mengosongkan; tombol disk menyimpan baris yang tampil ke file. 20 000 baris terakhir disimpan.
5. Pilih baris: klik satu, Shift+klik untuk memperluas. Ctrl+C atau klik kanan menyalinnya.

## Minta bantuan agen

1. Jalankan agen di Workspace (CLI-nya harus berjalan).
2. Di **Debugger**, saat program berhenti, klik **Ask agent**: alasan berhenti, exception, call stack, variabel, kode
   di sekitar baris dan output terakhir dikumpulkan. Kalau program tidak sedang berhenti, isi konsol yang dikirim.
   Di **Logs**, pilih baris (atau stack trace) lalu klik **Ask agent** (tanpa pilihan, 50 baris terakhir yang tampil
   dikirim).
3. Pilih agennya (agen milik proyek ada paling atas), ubah teksnya kalau perlu, lalu klik **Send**.
   *Yang terlihat:* teks muncul di CLI agen dan langsung dikirim (hapus centang **Submit it** untuk menekan Enter
   sendiri).

## Kalau ada masalah

- **GDB 14 or newer is needed**: GDB lama tidak punya DAP; pasang gdb yang lebih baru atau pakai LLDB.
- **No source file named …** di konsol dengan GDB: wajar sebelum program dimuat; breakpoint terpasang setelahnya
  (◌ menjadi ●).
- **Breakpoint tidak pernah kena**: build dengan informasi debug (`gcc -g`, `cargo build`, bukan `--release`).
- **ptrace: Operation not permitted** saat attach: lihat catatan `ptrace_scope` di atas.
- Sumber **Docker** atau **journal** bilang tidak bisa mulai: perintahnya belum ada atau user Anda tidak boleh
  membacanya; pesannya ditampilkan di daftar baris.
