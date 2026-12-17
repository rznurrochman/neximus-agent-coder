# Jendela agen

Satu jendela untuk setiap agen, berisi file, editor, terminal, todo, catatan, Git, detail, rekaman, review perubahan, dan parallel agent.

## Membuka dan menutupnya

- Klik **Open** di kartu agen, klik dua kali agen di jaringan, atau tekan `Ctrl+K` lalu ketik `open <nama>`.
- Bilah di atas menunjukkan keadaan agen (`Claude Code · working`) dan tombol-tombol ini:

| Tombol | Fungsinya |
|---|---|
| **Start** / **Stop** | Menjalankan atau menghentikan CLI agen. |
| Copy | Menyalin teks yang dipilih di terminal (`Ctrl+Shift+C`). |
| Paste | Mengetik isi clipboard ke CLI (`Ctrl+Shift+V`). |
| Simpan ke catatan | Menyimpan teks yang dipilih, atau semua yang ditampilkan CLI, ke catatan agen (tag `cli`). |
| Pop out | CLI di jendela tersendiri (lihat di bawah). |
| Maximize / restore | Jendela memenuhi Workspace, atau kembali seperti semula. |
| Close | Menutup jendela. Agen tetap berjalan. |

Arahkan pointer ke tombol untuk melihat namanya. Bilah atas menampilkan `Workspace › <agen>` selama jendela terbuka.

## Tab Workspace

### File

Folder agen tampil sebagai pohon di kiri, di bawah nama folder.

1. Klik sebuah folder untuk membukanya. Folder berat (`node_modules`, `.git`, `target`, `dist`, `.venv`, ...) tetap
   terdaftar, tetapi baru dibuka saat Anda membukanya. File tersembunyi berwarna abu-abu.
2. Klik dua kali sebuah file untuk membukanya di editor.
3. Ketik sebagian nama file di **Go to file…** lalu tekan `Enter`: file yang paling cocok terbuka (cukup huruf yang
   urutannya sama, misalnya `srvmain` menemukan `src/views/main.rs`).
4. Tombol di atas pohon membuat **file baru** atau **folder baru** di folder yang dipilih, dan **me-refresh** pohon.

Klik kanan sebuah entri:

| Entri | Fungsinya |
|---|---|
| **Open** | Membuka file di editor. |
| **Mention in CLI** | Mengetik path file ke prompt CLI yang berjalan, tanpa Enter: `@path` untuk Claude Code dan OpenCode, path biasa untuk yang lain. |
| **Open with default app** | Membuka file dengan program desktop untuk jenis itu (`xdg-open`). |
| **Build Windows .exe** (sebuah `.py`) | Membuat program Windows dari skrip itu di tab terminal baru: `build-exe` (PyInstaller di Wine) menulis `dist-windows/NAMA.exe` di sebelahnya. `build-exe` dipasang dari **Help > Dependencies > Alat build > Windows .exe from Python**; kalau belum ada, entri ini menawarkannya. |
| **Run with Wine** (sebuah `.exe` atau `.msi`) | Menjalankannya di Wine di tab terminal baru (`.msi` lewat `msiexec /i`). Wine dipasang dari **Help > Dependencies > Alat build > Wine (Windows programs)**. |
| **Show in file manager** | Menampilkannya di file manager Anda. |
| **Open terminal here** | Tab terminal baru agen di folder itu. |
| **Open desktop terminal here** | Program terminal desktop Anda di folder itu. |
| **New file…**, **New folder…** | Membuat satu di folder yang dipilih. |
| **Rename…** | Mengganti namanya. |
| **Delete** | Memindahkannya ke Trash (lewat `gio trash`). |
| **Copy path**, **Copy relative path** | Menyalin path lengkap atau path relatifnya. |
| **Open in the Files menu** | Membuka folder itu di menu **Files**. |

### Editor

- Setiap file terbuka di tab sendiri, dengan nomor baris dan warna untuk bahasa umum (Rust, C, C++, C#, Java,
  JavaScript, TypeScript, Python, Zig, GLSL, JSON, CSS, XML, HTML, Markdown).
- `Ctrl+S` atau **Save** menyimpan file dan mempertahankan jenis akhir barisnya. `● unsaved` menandai perubahan yang
  belum disimpan.
- Menutup tab yang punya perubahan akan bertanya dulu.
- File yang lebih besar dari 5 MB tidak dibuka (pakai VS Code). File yang bukan teks dibuka dengan program bawaan
  desktop.

### Terminal

- Tab pertama di atas terminal, `◆ <CLI>`, adalah CLI agen.
- **+** membuka terminal baru di folder agen, atau di folder yang dipilih di pohon. Terminal ini menjalankan shell agen
  dengan prompt dan variabel `NEXIMUS_AGENT_*` yang sama. Tabnya bernama `Terminal 2`, atau sesuai nama subfolder.
- **✕** di tab terminal menutupnya dan mengakhiri shell-nya. Tab yang shell-nya sudah berakhir bertuliskan `(ended)`.
- Perintah tab yang sedang tampil ada di sebelah kanan deretan tab.
- Di terminal: `Ctrl+Shift+C` menyalin, `Ctrl+Shift+V` menempel, memilih teks juga menyalinnya, `Shift+PageUp` dan
  `Shift+PageDown` menggulir. `Ctrl+C` tetap menjadi interrupt untuk program.
- Sebelum agen dijalankan, terminal menulis `The CLI is not running.` dengan tombol **Start**.

Seret pembatasnya untuk memberi ruang lebih ke pohon, editor, atau terminal.

## Tab Todo

1. Ketik sebuah todo di **Add a todo for this agent and press Enter**.
2. **Send** mengetiknya (beserta catatannya) ke CLI yang berjalan sebagai prompt dan menandainya sedang dikerjakan.
3. Tombol centang menandainya selesai atau belum; **✕** menghapusnya.

Judul tab menunjukkan jumlah todo yang belum selesai (`Todo 3`). Tombol **Todos** di kartu membuka tab ini.

*Kalau gagal:* `Start the agent first: the todo is typed into its CLI.`: jalankan agennya, lalu klik **Send** lagi.

## Tab Notes

Catatan milik agen ini, dengan editor yang sama seperti menu **Notes** (Markdown dengan pratinjau langsung, pin, tag,
kunci). Lihat [Notes](action:help.open:tutorial:notes).

## Tab Git

Repositori folder agen: branch, perubahan, diff, commit, pull, dan push, seperti menu **Git**. Tombol **Git** di kartu
membuka tab ini. Lihat [Git](action:help.open:tutorial:git).

## Tab Info

- Tombol: **Start** / **Stop**, **VS Code** (membuka folder di VS Code), **Folder** (di file manager), **Terminal**
  (tab terminal baru), **History**, **Recordings**, dan **Edit**.
- Detail: jenis, status, folder, baris perintah saat dijalankan, shell, Run as, apakah ikut berjalan bersama Neximus
  dan melanjutkan chat, id prosesnya, serta todo dan catatannya.

**VS Code** butuh VS Code terpasang: [VS Code](action:help.open:dep:vscode).

## Riwayat dan rekaman

Setiap sesi agen direkam (asciicast v2, di `~/.local/share/neximus/recordings/`; `asciinema play` juga bisa memutar
file-nya).

### Mencari apa yang dicetak agen

1. Klik **Info > History** (atau tekan `Ctrl+K` lalu ketik `history`).
2. Ketik kata di **Text the agents printed or you typed, then Enter** lalu tekan `Enter`.
3. Pilih sebuah baris di hasil lalu klik **Replay from here**.

**Search agent history** di palette mencari di semua agen sekaligus.

### Memutar ulang sesi

1. Klik **Info > Recordings** (atau **Recorded sessions** di palette).
2. Pilih sesi lalu klik **Replay**.
3. Di pemutar: **Pause** / **Play**, kecepatan **1×**, **2×**, dan **8×**, dan **End** untuk melompat ke akhir.

*Kalau gagal:* `No recordings yet: sessions of agents are recorded from now on.`: jalankan agen sekali.

## Review perubahan

Periksa apa yang diubah agen sebelum Anda meng-commit-nya.

1. **⋯** di kartu > **Review changes…** (atau `Ctrl+K` > `Review changes of <nama>`).
2. Setiap perubahan (hunk dari `git diff`) ditampilkan satu per satu: `Hunk 1 of 7`.
3. Pilih untuk masing-masing:
   - **Accept (stage)**: men-stage-nya untuk commit.
   - **Reject (undo in the file)**: membuang perubahan itu dari file. Bertanya dulu dan tidak bisa dibatalkan.
   - **Skip**: membiarkannya apa adanya.
4. Di akhir: `Done: 5 of 7 hunks accepted (staged). Commit them below.` Ketik **Commit message** lalu klik
   **Commit accepted**.

*Kalau gagal:* `Nothing to review: no unstaged changes.`: tidak ada perubahan, atau semuanya sudah di-stage. Pakai tab
**Git** untuk perubahan yang sudah di-stage.

## Parallel agent di git worktree

Beberapa agen bisa bekerja di satu repositori tanpa saling mengganggu: masing-masing mendapat branch dan folder
sendiri.

1. **⋯** di kartu > **Parallel agent (git worktree)…**.
2. Ketik nama branch (bawaannya `agent/task-1`) lalu konfirmasi.

*Yang terlihat:* `New agent on branch agent/task-1 in ...`, dan agen baru bernama `<nama> · agent/task-1` dengan CLI
dan pengaturan yang sama. Folder-nya `<repositori>-worktrees/<branch>` di samping repositori. Agen ini tidak ikut
berjalan bersama Neximus.

*Kalau gagal:* `<nama> is not in a git repository.`: folder agen harus berada di dalam repositori Git. Branch yang
sudah ada membuat `git worktree add` gagal: pilih nama lain.

Saat pekerjaan selesai:

1. Commit semuanya di parallel agent (review dulu kalau mau).
2. Di parallel agent: **⋯ > Merge back and remove (worktree agent)** lalu konfirmasi.

*Yang terlihat:* `Merged agent/task-1`. Branch-nya di-merge (`--no-ff`) ke branch agen asal, lalu worktree, branch, dan
parallel agent dihapus.

*Kalau gagal:*

- `The worktree has uncommitted changes: review and commit them first.`
- `The merge stopped: ...`: ada konflik. Selesaikan di folder agen asal (tab **Git**-nya), lalu coba lagi.

## CLI di jendela tersendiri

1. Klik tombol pop-out di atas jendela agen, atau **⋯ > CLI in its own window**.

*Yang terlihat:* jendela berjudul `<agen> — Neximus` berisi CLI, dengan tombol copy, paste, dan **Back to Neximus**.
Jendela agen menulis `The CLI is in a window of its own.` dengan tombol **Bring it back**.

2. Pindahkan ke monitor lain, taruh di samping editor Anda, ubah ukurannya.
3. **Back to Neximus** (atau **Bring it back**) mengembalikan CLI ke jendela agen.

Neximus mengingat ukuran jendela utamanya dan CLI mana saja yang di-pop-out, lalu membukanya dengan cara yang sama saat
dijalankan berikutnya.
