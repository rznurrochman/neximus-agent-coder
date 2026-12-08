# Quality

Untuk satu proyek: dependensi yang usang dan advisory-nya, pemindai rahasia dengan hook pre-commit, run GitHub Actions, serta linter dan test di satu tempat.

## Apa itu menu Quality

Menu **Quality** bekerja pada satu folder proyek sekaligus. Pilih foldernya di daftar **Project** di atas: folder
salah satu agen, atau **Choose a folder…** untuk folder lain (Neximus mengingat pilihan terakhir). Menu ini punya
empat tab:

| Tab | Fungsinya |
|---|---|
| **Dependencies** | Paket yang usang (current, wanted, latest, major / minor / patch) dan advisory keamanannya, dengan tombol update |
| **Secrets** | Mencari key, token, dan password di file dan riwayat git; memasang hook pre-commit |
| **CI** | Run GitHub Actions repositori: job, step, log, rerun, cancel, menjalankan workflow secara manual |
| **Lint & test** | Menjalankan linter, pemeriksa tipe, dan test proyek; masalah per file, output mentah |

Update, `act`, dan `gh auth login` berjalan di **terminal** di bagian bawah menu, jadi setiap baris yang dicetak
terlihat. Tombol **>_** di samping proyek menampilkannya lagi; **Hide** melipatnya.

[Buka Quality](action:nav.quality)

## Dependencies

1. Pilih proyek di atas dan buka tab **Dependencies**.
2. Tekan **Check**.
   *Yang terlihat:* "Checking Cargo…" (atau npm, Python...), lalu satu baris per paket yang usang atau punya
   advisory: ekosistemnya, paketnya, **Current** (terpasang), **Wanted** (versi terbaru yang diizinkan manifest),
   **Latest**, jenis update, dan advisory-nya (misalnya `2 high`).
3. Klik satu baris: di bawah tabel tampil perintah update-nya dan setiap advisory dengan tingkat keparahan, id, versi
   yang memperbaikinya, dan tombol untuk membukanya di web.
4. Update:
   - **Update** di satu baris mengambil versi yang diizinkan manifest (`cargo update -p`, `npm install pkg@wanted`,
     `composer update pkg`, `go get pkg@versi`, `pip install --upgrade`).
   - **To latest** mengambil versi major: manifest ikut diubah (`cargo add pkg@x`, `npm install pkg@latest`...) dan
     Neximus bertanya dulu, karena bisa merusak build.
   - **Update all compatible** menjalankan semua update yang diizinkan manifest (`cargo update`, `npm update`,
     `composer update`, `go get -u ./...`).
   - **Audit fix** (npm / pnpm) menerapkan perbaikan advisory.
   *Yang terlihat:* perintahnya berjalan di terminal; setelah selesai, pengecekan diulang.

Yang ditanyakan Neximus, per ekosistem:

| File proyek | Usang | Advisory |
|---|---|---|
| `Cargo.toml` | `cargo outdated` bila terpasang, kalau tidak `Cargo.lock` dibandingkan dengan indeks crates.io | `cargo audit` (keparahan dari skor CVSS) |
| `package.json` | `npm` / `pnpm` / `yarn outdated` | `npm` / `pnpm` / `yarn audit` |
| `pyproject.toml`, `requirements*.txt` | `pip list --outdated` di `.venv` / `venv` proyek (tanpa venv: hanya paket yang dideklarasikan proyek) | `pip-audit` |
| `composer.json` | `composer outdated` | `composer audit` |
| `go.mod` | `go list -m -u all` | `govulncheck` |

Daftar menampilkan paket **Outdated and vulnerable**; dropdown menyaringnya menjadi **Vulnerable only**, **Major
updates**, **Compatible updates**, atau **Direct dependencies**.

> Alat yang belum terpasang (cargo-audit, pip-audit, govulncheck…) tampil sebagai kartu berisi perintah instalasinya
> dan tombol **How to install** yang membukanya di pemeriksa dependensi Help. Ekosistem lain tetap dicek.

## Secrets

1. Buka tab **Secrets** dan tekan **Scan**.
   *Yang terlihat:* "Scanning the files… 200 read", lalu temuan dikelompokkan per file: barisnya, jenisnya (AWS key,
   token GitHub, private key, penugasan password…) dan nilainya **disamarkan** (`AKIA**********MB`): nilai utuhnya
   tidak pernah ditampilkan.
2. Centang **Whole git history** untuk memindai juga setiap commit di setiap branch: rahasia yang sudah dihapus tetap
   ada di riwayat (commit-nya tampil di baris).
3. Centang **Also gitleaks / trufflehog** untuk menjalankan keduanya juga bila terpasang (trufflehog menandai key yang
   masih berlaku sebagai **verified**).
4. Pada setiap temuan:
   - **Open** membuka file di baris itu di jendela agen (seperti menu Code).
   - **Ignore** menambahkannya ke `.neximus-secrets-ignore` di root proyek (setelah bertanya): pemindai dan hook
     melewatinya sejak itu. Commit file itu supaya tim ikut memakainya.
   - Tombol salin menyalin lokasi, aturan, dan nilai yang disamarkan.

Yang dicari pemindai bawaan: AWS access key dan secret key, token GitHub dan GitLab, token dan webhook Slack, key
Stripe, Google API key dan OAuth secret, API key OpenAI dan Anthropic, token npm dan Hugging Face, key SendGrid, private
key (`-----BEGIN … PRIVATE KEY-----`), JSON Web Token, password di URL koneksi, serta penugasan `password = "…"` /
`api_key: …` yang nilainya tampak acak (cek entropi; `changeme`, `${VAR}`, `process.env.X` dan sejenisnya dilewati).
File yang disembunyikan `.gitignore`, file biner, dan file di atas 2 MB dilewati.

**Bukan rahasia?** Selain **Ignore**, Anda bisa menulis `neximus:allow` di komentar pada baris itu, atau menambahkan
glob path (`tests/fixtures/**`) ke `.neximus-secrets-ignore`. **Allowlist** membuka file itu.

## Hook pre-commit

Hook ini memindai apa yang akan Anda commit dan menghentikan commit bila menemukan rahasia.

1. Di tab **Secrets**, tekan **Install** di kartu *Pre-commit hook*.
   *Yang terlihat:* "installed: a commit with a secret is stopped".
2. Commit seperti biasa. Bila perubahan yang di-stage berisi rahasia, git mencetak:

   ```
   neximus: 1 possible secret in the staged changes:
     config.py:12  AWS access key ID  AKIA**************MB  fp:3f2a…
   The commit was stopped. …
   ```

   Hapus rahasianya (pakai variabel lingkungan atau secret store), atau bila bukan rahasia, tambahkan baris `fp:`-nya
   ke `.neximus-secrets-ignore`. `git commit --no-verify` melewati hook sekali.

- Hook menjalankan `neximus --scan-secrets --staged <repo>`. Neximus dicari di tempatnya saat hook dipasang, lalu di
  `$APPIMAGE`, `~/.local/bin/neximus`, dan PATH. Bila tidak ada, hook mencetak catatan dan commit tetap jalan.
- Hook yang sudah ada (husky, pre-commit, skrip Anda) **tidak ditimpa**: Neximus bertanya, menyimpannya sebagai
  `pre-commit.neximus-chained`, dan menjalankannya setelah pemindaian. **Remove** mengembalikannya.
- `core.hooksPath` diikuti.

Anda juga bisa memindai dari terminal: `neximus --scan-secrets <folder>` (file), `--history` (semua commit), atau
`--staged`. Exit code 1 bila ada temuan.

## CI (GitHub Actions)

Tab CI membaca GitHub Actions repositori lewat **GitHub CLI** (`gh`).

1. Buka tab **CI**.
   - gh belum terpasang: kartu memberi tahu, dengan tombol **How to install**.
   - gh belum login: tekan **gh auth login**; login berjalan di terminal di bawah.
2. *Yang terlihat:* run terbaru (status, nomor, judul, workflow, branch, event, durasi). Dropdown menampilkan satu
   workflow; kotak branch menyaring per branch (Enter).
3. Klik satu run: job dan step-nya di kanan, log di bawahnya, **step yang gagal lebih dulu**. **Full log** menambahkan
   log semua step.
4. Tindakan pada run: **Rerun**, **Rerun failed jobs**, **Cancel** (bertanya dulu), **↗** membukanya di GitHub.
5. **Run workflow…** menjalankan workflow yang punya trigger `workflow_dispatch`: pilih branch dan isi input-nya
   (teks, pilihan, kotak centang, sesuai yang dideklarasikan file workflow).

Selama run masih antre atau berjalan, daftar dan run itu diperbarui setiap beberapa detik.

**Run locally (act)…** menjalankan workflow di komputer ini dengan [act](https://github.com/nektos/act) di terminal:
pilih file workflow, event, dan opsional satu job. act butuh Docker; run pertama mengunduh image runner.

## Lint & test

1. Buka tab **Lint & test**.
   *Yang terlihat:* satu kotak centang per alat yang cocok untuk proyek, misalnya `cargo clippy`, `cargo test` untuk
   proyek Rust. Alat yang belum terpasang tampil abu-abu, dengan cara memasangnya.
2. Hapus centang yang tidak diinginkan lalu tekan **Run**. Alat berjalan satu per satu (**Stop** menghentikan yang
   sedang berjalan).
3. *Yang terlihat:* satu chip per alat (passed / failed, ringkasan dan waktunya) dan, di **Problems**, masalah
   dikelompokkan per file beserta jumlahnya: baris, pesan, aturan, dan alatnya. Klik satu masalah untuk membuka file
   di baris itu.
4. **Output** menampilkan output mentah setiap alat (tombol **Output** pada chip langsung ke sana).

| Proyek | Alat |
|---|---|
| Rust | `cargo clippy --message-format=json`, `cargo test` |
| JavaScript / TypeScript | `eslint -f json`, `tsc --noEmit`, script `test` di package.json |
| Python | `ruff check`, `mypy` (bila dikonfigurasi), `pytest` (bila ada test); alat dari venv lebih dulu |
| Go | `go vet`, `golangci-lint`, `go test -json` |
| PHP | `phpstan`, `phpunit` (dari `vendor/bin`) |

Run terakhir setiap folder disimpan di komputer ini: tetap ada saat Anda kembali.

## Pemecahan masalah

| Masalah | Yang dilakukan |
|---|---|
| "No package manager found" | Folder tidak punya `Cargo.toml`, `package.json`, `pyproject.toml`, `requirements.txt`, `composer.json`, atau `go.mod` di tingkat atas: pilih folder root proyek. |
| npm: "current" kosong | Jalankan `npm install` dulu: npm membandingkan dengan `node_modules`. |
| Paket Python tidak lengkap | Tanpa `.venv`, hanya paket yang dideklarasikan proyek yang dibandingkan, sesuai yang terpasang untuk `python3`. |
| CI: "No runs" | Folder bukan repositori GitHub, atau belum punya workflow. |
| Hook bilang Neximus tidak ditemukan | Pasang AppImage sebagai `~/.local/bin/neximus` (Help > Install the AppImage) atau set `NEXIMUS_BIN`. |
| Temuan ternyata bukan rahasia | **Ignore**, atau tulis `neximus:allow` di baris itu. |
