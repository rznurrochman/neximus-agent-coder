# Login ke CLI agen

Pasang Claude Code, Codex CLI, Gemini CLI, OpenCode, atau agy dari Settings, lalu login ke masing-masing satu kali.

## 1. Pasang CLI-nya

1. Buka **Settings** dan gulir ke **Agent CLIs**. [Buka Settings](action:nav.settings)
2. Setiap CLI punya baris dengan perintah dan keadaannya: versinya kalau sudah terpasang (arahkan pointer untuk melihat
   path-nya), `not installed` kalau belum.
3. Klik **Install** (atau **Update**) di baris tersebut.

| CLI | Yang dijalankan installer |
|---|---|
| Claude Code | `curl -fsSL https://claude.ai/install.sh \| bash` |
| Codex CLI | `npm install -g @openai/codex@latest` |
| Gemini CLI | `npm install -g @google/gemini-cli@latest` |
| OpenCode | `curl -fsSL https://opencode.ai/install \| bash` |
| agy (Antigravity CLI) | `curl -fsSL https://antigravity.google/cli/install.sh \| bash` |

*Yang terlihat:* terminal di bawah daftar dengan output installer (mungkin installer bertanya sesuatu di sana), baris
itu bertuliskan `installing...`, lalu versinya setelah selesai.

*Kalau gagal:*

- `npm was not found: install Node.js 20+ first`: Codex CLI dan Gemini CLI butuh Node.js dan npm.
  [Pasang Node.js](action:help.open:dep:node).
- `npm's global folder (...) is not writable: installing into ~/.local instead.` bukan error: CLI dipasang ke
  `~/.local/bin`, tanpa sudo. Pastikan `~/.local/bin` ada di `PATH` Anda (lihat
  [Memasang AppImage](action:help.open:tutorial:install-appimage)).
- `installer failed (exit N)`: klik **Log** untuk membaca outputnya lagi. `curl` harus terpasang:
  [curl](action:help.open:dep:curl).
- Barisnya tetap `not installed` setelah instalasi berhasil: klik **Check again**. Neximus mencari CLI seperti login
  shell mencarinya, jadi buka terminal baru dan periksa apakah `command -v claude` (atau `codex`, ...) menemukannya.

Pemeriksa dependensi juga menampilkan setiap CLI: [Claude Code](action:help.open:dep:claude),
[Codex CLI](action:help.open:dep:codex), [Gemini CLI](action:help.open:dep:gemini),
[OpenCode](action:help.open:dep:opencode), [agy](action:help.open:dep:agy).

## 2. Dua cara login

- **Di menu Accounts (paling mudah).** Setiap CLI punya akun **Default**: login normalnya. **Log in** menjalankan
  login milik CLI itu sendiri di terminal di sana. Link yang dicetaknya menjadi tombol **Open login link** (dengan
  **Copy**), dan kode dari browser bisa ditempel di **Paste the code from the browser here** lalu dikirim dengan
  **Send**. [Buka Accounts](action:nav.accounts)
- **Di terminal agen.** Jalankan agen dengan CLI itu dan ikuti pertanyaan CLI saat pertama kali dijalankan.

Keduanya login dengan cara yang sama: akun Default adalah login normal CLI, yang dipakai oleh semua terminal di
komputer ini.

### Login dari menu Accounts

1. Buka **Accounts**.
2. Cari bagian CLI tersebut (Claude Code, Codex CLI, Gemini CLI, agy (Antigravity CLI), OpenCode).
3. Di akun **Default**-nya, klik **Log in**. Untuk Codex CLI, pilih dulu caranya: **Browser (this machine)** atau
   **Device code (any browser)**.
4. Ikuti terminalnya. Klik **Open login link** saat link muncul, login di browser, dan tempel kodenya kembali kalau
   CLI memintanya.

*Yang terlihat:* `● Signed in` (dengan e-mail atau paket akun kalau CLI menyimpannya) di akun tersebut.

*Kalau gagal:* `○ Not signed in` berarti login belum selesai: klik **Log in** lagi. `? Sign-in not known` berarti
CLI tidak menyimpan tanda login yang bisa dibaca: jalankan agen dengan CLI itu untuk memeriksa.

## 3. Setiap CLI

### Claude Code

- Menu Accounts: **Log in** menjalankan `claude auth login`.
- Di terminal: saat pertama kali, `claude` meminta Anda memilih tema dan cara login (langganan Claude Anda, atau akun
  Anthropic Console yang ditagih per pemakaian API), lalu membuka browser. Setelah itu, ketik `/login` di dalam Claude
  Code untuk login lagi atau berganti akun.
- API key di variabel `ANTHROPIC_API_KEY` juga dipakai.

Dokumentasi: https://docs.claude.com/en/docs/claude-code/setup

### Codex CLI

- Menu Accounts: **Log in** menjalankan `codex login` (**Browser (this machine)**) atau `codex login --device-auth`
  (**Device code (any browser)**, untuk komputer tanpa browser).
- Di terminal: jalankan `codex login`, atau `codex` saja, lalu pilih **Sign in with ChatGPT** (paket ChatGPT Anda) atau
  API key OpenAI.
- Dengan API key: `printenv OPENAI_API_KEY | codex login --with-api-key`.
- **Log out** menjalankan `codex logout`.

Dokumentasi: https://github.com/openai/codex

### Gemini CLI

- Menu Accounts: **Log in** menjalankan `gemini`. Terminalnya menulis: Choose "Login with Google", finish in the
  browser, then type `/quit` (pilih "Login with Google", selesaikan di browser, lalu ketik `/quit`).
- Di terminal: saat pertama kali, `gemini` menanyakan cara autentikasi: **Login with Google**, API key Gemini, atau
  Vertex AI. Di dalamnya, `/auth` mengganti caranya.
- Dengan API key: atur `GEMINI_API_KEY` (dari Google AI Studio) di environment Anda, misalnya di `~/.profile`:

  ```bash
  export GEMINI_API_KEY="kunci-anda"
  ```

- Untuk logout: ketik `/logout`, lalu `/quit`.

Dokumentasi: https://github.com/google-gemini/gemini-cli

### OpenCode

- Menu Accounts: **Log in** menjalankan `opencode auth login`.
- Di terminal: `opencode auth login` menanyakan provider (Anthropic, OpenAI, OpenRouter, ...) beserta login atau API
  key-nya. Jalankan lagi untuk menambah provider lain.
- **Log out** menjalankan `opencode auth logout`.

Dokumentasi: https://opencode.ai/docs

### agy (Antigravity CLI)

- Menu Accounts: **Log in** menjalankan `agy`. Terminalnya menulis: Choose "Google OAuth", open the link, paste the
  code back here, then quit agy (`Ctrl+C`) (pilih "Google OAuth", buka link-nya, tempel kodenya kembali di sini, lalu
  keluar dari agy dengan `Ctrl+C`).
- Di terminal: jalankan `agy` dan ikuti langkah yang sama.
- Untuk logout: ketik `/logout`, lalu keluar dari agy (`Ctrl+C`).
- agy tidak menyimpan log pemakaian yang bisa dibaca, jadi Neximus tidak menampilkan pemakaian token untuknya.

Dokumentasi: https://antigravity.google

## API key untuk satu proyek saja

Variabel di tab **.env** menu **Tools** (vault terenkripsinya) diberikan ke agen yang dijalankan di folder proyek
tersebut. Lihat [Tools](action:help.open:tutorial:tools).

## Selanjutnya

- [Agen pertama Anda](action:help.open:tutorial:first-agent)
- [Beberapa akun per CLI](action:help.open:tutorial:accounts)
