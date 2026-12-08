# Agen pertama Anda

Tambahkan folder proyek sebagai agen, jalankan CLI-nya, lalu buka jendelanya.

## Sebelum mulai

- Sebuah CLI agen sudah terpasang dan Anda sudah login. Pasang di **Settings > Agent CLIs**
  ([Buka Settings](action:nav.settings)) lalu login: [Login ke CLI agen](action:help.open:tutorial:agent-logins).
- Anda punya folder proyek, misalnya `/home/anda/projects/my-app`.

## 1. Buka dialognya

1. Buka **Workspace**. [Buka Workspace](action:nav.agents)
2. Klik **+ Add agent** di kanan atas (atau tekan `Ctrl+K`, ketik `add`, lalu tekan `Enter`).

*Yang terlihat:* dialog **Add an agent**.

## 2. Isi dialognya

| Kolom | Isinya |
|---|---|
| **Name** | Nama pendek, misalnya `My app`. Kosong: nama folder. |
| **Folder** | Folder proyek, sebagai path lengkap. **Browse…** memilihnya; kalau **Name** kosong, nama folder dipakai. |
| **CLI** | Program yang bekerja di folder itu (lihat tabel di bawah). |
| **Command** | Biarkan kosong untuk memakai perintah CLI itu sendiri (`claude`, `codex`, ...). Isi untuk menjalankan file lain, misalnya `~/bin/claude-beta`. |
| **Arguments** | Argumen tambahan di bagian akhir, misalnya `--model sonnet`. |
| **Shell** | Shell yang menampung CLI. **Default (Settings)** memakai shell dari **Settings > Shell**. Shell yang tidak terpasang ditandai `(not found)`. |
| **Run as** | Kosong: Anda sendiri. `root` atau nama user lain: shell dijalankan lewat `sudo -H -u <user>`. |

Pilihan CLI:

| CLI | Yang dijalankan |
|---|---|
| Claude Code | `claude` |
| agy | `agy` |
| Gemini CLI | `gemini` |
| Codex CLI | `codex` |
| OpenCode | `opencode` |
| No CLI (choose when starting) | belum ada: file, editor, Git, todo, dan catatan folder itu berfungsi; **Start** menanyakan CLI mana yang dijalankan |
| Terminal (shell only) | shell biasa di folder itu |
| Custom command | program di **Command** |

Lalu dua opsi:

- **Resume the previous chat when it starts** (aktif secara bawaan). Neximus menambahkan flag resume milik CLI:

  | CLI | Flag |
  |---|---|
  | Claude Code | `--continue`, hanya jika folder itu sudah punya chat Claude |
  | agy | `--continue` |
  | Gemini CLI | `--resume latest` |
  | Codex CLI | `resume --last` |
  | OpenCode | `--continue`, hanya jika OpenCode sudah punya sesi untuk folder itu |

- **Start with Neximus**: agen ikut berjalan setiap kali Neximus dijalankan.

Klik **Add agent**.

*Yang terlihat:* pesan `<nama> joined the office`, kartu baru di daftar **Agents** di kanan, dan node baru di
jaringan di tengah.

*Kalau gagal:* dialog menulis masalahnya dengan warna merah:

- `Folder is required.`: ketik atau pilih folder.
- `Folder must be an absolute path, e.g. /home/me/projects/my-app`: awali path dengan `/`.
- `Folder does not exist: ...`: periksa ejaannya, atau buat foldernya dulu.
- Kalau **Browse…** tidak membuka dialog, ketik path-nya saja.

## 3. Kartu agen

Setiap kartu menunjukkan:

- titik berwarna dan label keadaan:

  | Label | Artinya |
  |---|---|
  | `stopped` (abu-abu) | belum dijalankan |
  | `running` (biru) | CLI berjalan dan sedang diam |
  | `working` (hijau) | CLI sedang mencetak output: sedang bekerja |
  | `your turn` (kuning) | sudah selesai dan menunggu jawaban Anda |
  | `stopping` (kuning) | sedang dihentikan |
  | `exited` (merah) | CLI berhenti dengan sendirinya |

- tombol start / stop (▶ / ■) di kanan atas,
- jenis CLI dan folder (`~/...`), serta tugas terakhir dari menu **Tools** (✓ atau ✗) jika ada,
- bilah token agen hari ini, jika CLI menyimpan log pemakaian,
- tombol-tombol: **Open** (file, editor, dan terminal), Todos, Open in VS Code, Open the folder, New terminal tab, Git,
  dan **⋯** (More: start atau stop, detail, terminal desktop, CLI di jendela sendiri, parallel agent, review changes,
  **Edit agent**, **Delete agent**).

Kotak pencarian di atas daftar menyaring berdasarkan nama, folder, jenis, dan keadaan. Penghitung di bilah atas
menunjukkan berapa agen yang berjalan, bekerja, dan menunggu Anda. Panel **Usage** di atas daftar menunjukkan token
setiap CLI.

Di jaringan di tengah: seret untuk menggeser, pakai roda mouse untuk zoom, klik dua kali sebuah agen untuk
membukanya, dan klik kanan untuk menu yang sama dengan **⋯**.

## 4. Jalankan

1. Klik ▶ di kartu (atau **Start** di jendela agen).

*Yang terlihat:* `Started <nama>`, lalu keadaan `running`, dan tidak lama kemudian `working` atau `your turn`.

Untuk agen dengan **No CLI (choose when starting)**, sebuah menu menanyakan CLI mana yang dipakai.

*Kalau gagal:* kotak **Could not start** menjelaskan sebabnya:

- `Folder does not exist: ...`: folder dipindah atau dihapus. Perbaiki di **Edit agent**.
- `<Shell> was not found on this machine. Choose another shell in Settings or on the agent.`: pasang shell tersebut
  atau pilih shell lain.
- CLI-nya sendiri mencetak `command not found`: CLI belum terpasang, atau login shell Anda tidak menemukannya. Pasang
  di **Settings > Agent CLIs** lalu klik **Check again**.

CLI berjalan di login shell (`bash -l -i`), jadi `PATH` dari `~/.profile` dan `~/.bashrc` berlaku (nvm, paket global
npm, `~/.local/bin`). Saat CLI selesai, shell-nya tetap terbuka di terminal.

## 5. Buka jendelanya

1. Klik **Open** di kartu, atau klik dua kali agen di jaringan.

*Yang terlihat:* jendela agen di atas jaringan, dengan nama dan keadaannya di atas, dan tab **Workspace**, **Todo**,
**Notes**, **Git**, dan **Info**. Tab **Workspace** berisi file folder di kiri, editor di tengah, dan terminal CLI di
bawahnya.

2. Klik terminal dan bicaralah dengan CLI seperti di terminal mana pun.
3. Tutup jendela dengan ✕ di kanan atas. Agen tetap berjalan.

Semua isi jendela itu: [Jendela agen](action:help.open:tutorial:agent-window).

## 6. Hentikan

Klik ■ di kartu, **Stop** di jendela agen, atau **Stop** di menu **⋯**. Neximus mengakhiri CLI beserta program yang
dijalankannya.

## Mengubah atau menghapus agen

- **⋯ > Edit agent** (atau **Info > Edit**) membuka dialog yang sama. Perubahan berlaku saat agen dijalankan lagi.
- **⋯ > Delete agent** bertanya dulu. Folder dan file-nya tetap ada; todo agen dihapus dan catatannya menjadi catatan
  global.

## Selanjutnya

- [Login ke CLI agen](action:help.open:tutorial:agent-logins)
- [Beberapa akun per CLI](action:help.open:tutorial:accounts)
- [Agen tetap berjalan saat Neximus ditutup](action:help.open:tutorial:keep-running)
