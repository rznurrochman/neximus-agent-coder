# Beberapa akun per CLI

Menu Accounts menyimpan lebih dari satu login untuk setiap CLI agen dan memindahkan agen ke akun berikutnya saat batas pemakaiannya tercapai.

## Cara kerjanya

- Setiap CLI (Claude Code, Codex CLI, Gemini CLI, agy, OpenCode) punya akun **Default**: login dan folder normalnya
  (`~/.claude`, `~/.codex`, ...).
- Setiap akun lain mendapat folder profil di `~/.local/share/neximus/accounts/<cli>/`. Di folder itu semuanya kecuali
  login adalah link ke folder normal CLI, jadi chat, memori, pengaturan, skill, dan plugin dipakai bersama: hanya
  login-nya yang berbeda. `--continue` melanjutkan chat yang sama, akun mana pun yang menjalankannya.
- CLI diarahkan ke profil itu lewat variabel: `CLAUDE_CONFIG_DIR` (Claude Code), `CODEX_HOME` (Codex CLI),
  `GEMINI_CLI_HOME` (Gemini CLI), `XDG_DATA_HOME` (OpenCode), atau `HOME` miliknya sendiri (agy).
- **Rotasi** adalah urutan akun sebuah CLI. Saat CLI sebuah agen mengatakan batas pemakaian tercapai, Neximus menandai
  akun itu terbatas dan menjalankan ulang agen dengan akun berikutnya dalam rotasi yang sudah login dan tidak terbatas.
  Chat-nya dilanjutkan.

[Buka Accounts](action:nav.accounts)

## 1. Tambah akun

1. Buka **Accounts**.
2. Klik **+ Add account** di kanan atas lalu pilih CLI-nya, atau klik **+ Add account** di bagian CLI tersebut.

*Yang terlihat:* `Added Account 2: log in to it next` dan kartu akun baru.

3. Klik **Rename** untuk memberi nama yang jelas, misalnya `Kerja` atau `Pribadi`.

## 2. Login ke akun itu

1. Di akun tersebut, klik **Log in**. Untuk Codex CLI, pilih dulu **Browser (this machine)** atau
   **Device code (any browser)** di daftar di sampingnya.
2. Terminal terbuka di atas menu dengan login milik CLI itu. Saat link dicetak, klik **Open login link** (atau
   **Copy** untuk membukanya di browser komputer lain).
3. Login **dengan akun yang lain itu** di browser. Kalau browser sudah login dengan akun biasa Anda, pakai jendela
   private atau logout dulu.
4. Kalau CLI meminta kode, tempel di **Paste the code from the browser here** lalu klik **Send**.
5. Setelah login selesai, klik **Close** (atau **Stop** untuk mengakhiri terminal).

*Yang terlihat:* `● Signed in` di akun itu, dengan e-mail atau paketnya kalau CLI menyimpannya.

*Kalau gagal:* `○ Not signed in`: klik **Log in** lagi. **Log in again** pada akun yang sudah login mengganti
login-nya. Tombol **↻** di kanan atas membaca semua login lagi.

Detail setiap CLI: [Login ke CLI agen](action:help.open:tutorial:agent-logins).

## 3. Kartu akun

| Bagian | Fungsinya |
|---|---|
| Urutan dalam rotasi (1, 2, ...) | Urutan akun dicoba. **↑** dan **↓** memindahkannya. |
| `default` | Login normal CLI. Tidak bisa dihapus. |
| `in use` | Sedang dipakai oleh agen yang berjalan. |
| `Limited until ...` | Sudah mencapai batas pemakaian. **Clear** membuatnya bisa dipakai lagi sekarang. |
| Pemakaian | Token yang dipakai akun ini dalam 5 jam terakhir, hari ini, dan 7 hari; untuk Claude Code juga batas paketnya (5 jam, mingguan) sebagai bilah, `as of` saat terakhir Claude Code memperbaruinya. |
| **Agents:** | Agen yang berjalan (hijau) atau akan dijalankan (abu-abu) dengan akun ini. |
| **In rotation** | Mati: agen tidak pernah pindah ke akun ini dengan sendirinya. |
| **Copy command** | Menyalin baris perintah yang menjalankan CLI dengan akun ini di terminal mana pun. |
| **Log out** | Menjalankan logout milik CLI untuk akun ini. |
| **Delete** | Klik dua kali (**Sure? Delete**). Menghapus akun dan folder profilnya. Tidak bisa selama ada agen yang berjalan dengannya. |

## 4. Saat batas pemakaian tercapai

1. Sebuah agen bekerja dengan suatu akun dan CLI mencetak pesan batasnya, misalnya
   `You've hit your limit · resets 3pm` (Claude Code), `You've hit your usage limit ... try again in ...` (Codex CLI),
   atau error kuota (Gemini CLI, agy, OpenCode).
2. Neximus menunggu sampai CLI diam, lalu menandai akun itu `Limited until` waktu yang disebut di pesan tersebut
   (satu jam kalau tidak ada).
3. Neximus menghentikan agen dan menjalankannya lagi dengan akun berikutnya dalam rotasi yang **In rotation**, sudah
   login, dan tidak terbatas. Terminalnya menulis `[neximus] switching to the account ...`.
4. Begitu CLI siap, Neximus mengetik teks dari **After an automatic switch, type this into the CLI** (bawaannya
   `continue`) lalu menekan Enter, agar agen melanjutkan tugasnya.

*Yang terlihat:* pesan seperti `My app: Kerja hit its usage limit (until ...); going on with Pribadi.`

*Kalau gagal:* `... and no other account of Claude Code is free.`: semua akun lain terbatas, belum login, atau di luar
rotasi. Agen dibiarkan apa adanya; tambahkan atau login ke akun lain, atau tunggu waktu reset.

Untuk mengubah teks yang diketik setelah pergantian, ubah kotak di atas menu lalu klik **Save**. Kosong: tidak ada yang
diketik.

## Akun mana yang dipakai agen

- Agen baru memakai akun **Default** CLI-nya.
- Setelah pergantian otomatis, agen tetap memakai akun baru itu pada saat dijalankan berikutnya.
- Agen yang **Run as**-nya diisi (user lain atau root) memakai login milik user itu, dan agen **Custom command** tidak
  memakai akun.
- Agen yang dibawa dari aplikasi Electron tetap memakai akun yang dimilikinya di sana.

> Dialog **Edit agent** di aplikasi native belum punya kolom akun. Untuk menjalankan agen dengan akun lain secara
> manual, pakai **Copy command** di akun tersebut dan jalankan di tab terminal agen.

## Catatan

- Akun berlaku untuk agen di Workspace. Tab Konsole atau terminal Anda sendiri memakai login Default CLI, kecuali Anda
  menjalankan perintah dari **Copy command**.
- Pemakaian dibaca dari log yang disimpan CLI di komputer ini (`~/.claude/projects`, `~/.codex/sessions`,
  `~/.gemini/tmp`, database OpenCode). Tidak ada yang dikirim ke mana pun. agy tidak menyimpan log yang bisa dibaca,
  jadi tidak ada pemakaian yang ditampilkan untuknya.
