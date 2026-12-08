# Git

Lihat repositori Anda sebagai grafik commit, stage dan commit perubahan, kelola branch, tag, stash dan remote, serta buka pull request GitHub.

## Yang Anda perlukan

- `git` di komputer ini: [Install git](action:help.open:dep:git). Tanpa git, menu Git menampilkan *git was not found on this machine*.
- Nama dan e-mail Anda di git (sekali per komputer):

```bash
git config --global user.name "Nama Anda"
git config --global user.email "anda@example.com"
```

- Untuk pull dan push: cara login yang tidak menanyakan password. Neximus menjalankan `git` milik sistem, dan tidak bisa mengetikkan password. Pakai salah satu:
  - kunci SSH di ssh-agent (atau kunci tanpa passphrase), lihat [tutorial SSH](action:help.open:tutorial:ssh);
  - credential helper git;
  - untuk github.com lewat HTTPS: **Connect GitHub** (di bawah).

Konfigurasi git, credential helper dan kunci SSH Anda berlaku sama seperti di terminal.

## Sekilas menu Git

[Buka Git](action:nav.git)

- **Kiri:** daftar **Repositories**. Ada dua kelompok: **Agents** (folder setiap agent) dan **Repositories** (folder yang Anda tambahkan atau clone). Kotak *Filter repositories…* menyaring daftar. Di bawah ada **Connect GitHub**.
- **Kanan:** setiap repositori yang Anda buka menjadi satu tab. Setiap tab berisi toolbar, panel branch, grafik commit dan panel detail.

Tab **Git** di jendela agent menampilkan tampilan yang sama untuk folder agent tersebut.

## Menambahkan repositori

1. Klik **+ Add repository** di bar atas (atau **+ Repository** di atas daftar).
   *Yang terlihat:* dialog *Add a repository*.
2. Untuk membuka folder yang sudah ada di komputer ini, biarkan **Open a folder on this machine** terpilih.
3. Ketik path lengkap di **Folder**, atau klik **Browse…** lalu pilih foldernya.
4. Klik **Add**.
   *Yang terlihat:* folder muncul di kelompok **Repositories** dan terbuka sebagai tab.
   *Kalau gagal:* *Folder does not exist* berarti path-nya salah. Pakai **Browse…** untuk memilihnya.

Folder yang belum menjadi repositori git menampilkan *Not a git repository*. Klik **Initialize a repository here** untuk menjalankan `git init` di sana.

### Clone dari URL

1. Klik **+ Add repository**.
2. Pilih **Clone from a URL**.
3. Tempel **Repository URL** (misalnya `https://github.com/saya/app.git` atau `git@github.com:saya/app.git`).
4. Di **Clone into this folder**, ketik atau **Browse…** ke folder induknya (folder itu harus sudah ada).
5. Opsional: ketik **New folder name**.
6. Klik **Clone**.
   *Yang terlihat:* *Cloning …*, lalu *Cloned into …*, dan repositori baru muncul di daftar.
   *Kalau gagal:* untuk repositori privat, hubungkan GitHub dulu (HTTPS) atau pakai URL SSH dengan kunci di ssh-agent.

### Menu klik kanan di daftar

Klik kanan sebuah repositori untuk **Open**, **Open the folder**, **Open a terminal here** dan **Copy path**. Repositori yang Anda tambahkan juga punya **Remove from this list**: folder dan repositorinya tetap seperti semula.

## Tampilan repositori

### Toolbar

| Tombol | Fungsinya |
|---|---|
| Tombol panel branch (paling kiri) | menampilkan atau menyembunyikan branch, tag dan stash |
| **Pull** | pull branch yang aktif |
| ▾ di samping Pull | **Fetch all remotes**, dan cara Pull bekerja: **Pull (fast-forward only)**, **Pull (merge)** atau **Pull (rebase)** (yang dicentang yang dipakai) |
| **Push** | push branch yang aktif |
| ▾ di samping Push | **Push**, **Force push (with lease)…**, **Push all tags**, dan bila GitHub terhubung **Push and open a pull request…** |
| **Fetch** | fetch semua remote |
| **Branch** | branch baru di HEAD |
| **Stash** | menyimpan perubahan ke stash |
| **Pop** | menerapkan lalu menghapus stash terakhir |
| *Find commits* | mencari commit; `Enter` lompat ke hasil berikutnya |
| Refresh | membaca ulang repositori |

Di samping nama repositori terlihat branch yang aktif dan berapa commit ia di depan atau di belakang upstream-nya.

### Grafik commit

Bagian tengah menampilkan commit dengan branch-nya di jalur berwarna, dengan label untuk **HEAD**, branch lokal, branch remote (ikon awan) dan tag. Kolomnya **Graph**, **Commit message**, **Author** dan **Date**. Bila working tree punya perubahan, baris paling atas adalah **// WIP** dengan jumlah file yang berubah.

- Klik sebuah commit untuk melihat detailnya di kanan: file yang diubah, parent-nya (klik untuk lompat ke sana) dan SHA (klik untuk menyalin).
- Riwayat yang panjang dimuat per halaman: klik **Load … more commits** di bawah.
- Gunakan tombol panah, `Page Up` / `Page Down`, `Home` dan `End` untuk menggulir.

### Klik kanan sebuah commit

- **Check out this commit (detached)**
- **Create branch here…**, **Create tag here…**
- **Cherry-pick onto** branch yang aktif
- **Revert this commit**
- **Reset** branch yang aktif **to here: soft**, **mixed** atau **hard**
- **Interactive rebase from here…**
- **Copy SHA**, **Copy message**

## Stage dan commit perubahan

1. Klik baris **// WIP** di atas grafik.
   *Yang terlihat:* di kanan ada daftar **Unstaged files** dan **Staged files** (dan **Conflicted files** saat ada konflik), serta kotak commit.
2. Stage apa yang ingin Anda commit:
   - **Stage** pada satu file, atau **Stage all** untuk semua file;
   - atau buka diff sebuah file lalu stage hunk atau baris tertentu (lihat *Diff* di bawah).
   **Unstage** / **Unstage all** mengembalikan file. **Discard** membuang perubahan satu file; **Discard all** membuang semua perubahan dan menghapus file baru. Keduanya bertanya dulu.
3. Ketik **Summary (required)**. Opsional: **Description**.
4. Klik tombol commit, atau tekan `Ctrl+Enter` di kotak summary atau description.
   *Yang terlihat:* tombolnya bertuliskan **Commit changes to N files**. Bila belum ada yang di-stage, tulisannya **Stage all & commit** dan semua file di-stage dulu. Commit baru muncul di atas grafik.
   *Kalau gagal:* *Write a summary for the commit* berarti summary masih kosong. *Git does not know your name and e-mail yet* berarti Anda perlu menjalankan perintah `git config` di awal halaman ini.

Untuk mengubah commit terakhir, centang **Amend previous commit** sebelum commit.

## Diff, riwayat dan blame

Klik sebuah file (di daftar perubahan atau di daftar file sebuah commit) untuk membuka diff-nya di atas grafik. Klik kanan untuk **Show the diff**, **File history**, **Blame**, **Stage** / **Unstage** / **Discard changes** dan **Copy path**.

Di dalam diff:

- **Unified** atau **Split** (berdampingan), dan **Full file** untuk seluruh isi file, bukan hanya perubahannya.
- Untuk perubahan working tree: **Stage hunk** / **Discard hunk** / **Unstage hunk** di setiap hunk, dan **Stage file** / **Discard file** / **Unstage file** di atas.
- Baris tertentu: klik baris `+` / `-` yang Anda mau (`Shift`+klik untuk rentang), lalu **Stage lines**, **Unstage lines** atau **Discard lines** di bar atas. **Clear** menghapus pilihan.
- **History** menampilkan commit yang mengubah file itu. **Blame** menunjukkan siapa yang mengubah setiap baris.
- `Esc` (atau tombol ×) menutup diff.

## Branch, remote, tag dan stash

Panel kiri berisi **Local**, **Remote**, **Pull requests**, **Tags** dan **Stashes**. Kotak *Filter branches, tags…* menyaringnya. Tombol di atasnya menambah **Branch**, **Remote**, **Tag** atau **PR**.

### Membuat branch

1. Klik **Branch** di toolbar (atau klik kanan commit: **Create branch here…**).
2. Ketik **Name**, misalnya `feature/perubahan-saya`.
3. Biarkan **Check it out** dicentang untuk langsung pindah ke branch itu.
4. Klik **Create branch**.
   *Yang terlihat:* *Branch … created*, dan branch muncul di **Local**.

### Pindah, merge dan rebase

- **Klik dua kali** branch lokal untuk check out. Klik dua kali branch remote untuk check out branch lokal yang mengikutinya.
- **Seret** sebuah branch (dari daftar atau labelnya di grafik) ke branch lain, lalu pilih **Merge … into …** atau **Rebase … onto …**.
- Klik kanan branch lokal untuk: **Check out**, **Merge … into** branch aktif, **Rebase** branch aktif **onto** branch itu, **Push** (atau terbitkan ke remote), **Force push…**, **Pull**, **Set upstream…**, **Open a pull request…** (dengan GitHub), **New branch from here…**, **Rename…**, **Delete** dan **Copy branch name**.
- Klik kanan branch remote untuk check out, merge, rebase, **Delete … on the remote** dan **Copy name**.
- Klik kanan nama remote untuk **Fetch** atau **Remove remote** (hanya tautannya di sini yang dihapus).

Menghapus branch, branch remote, tag atau stash, force push, reset hard dan discard all selalu bertanya dulu.

### Interactive rebase

1. Klik kanan commit tertua yang ingin Anda ubah, lalu pilih **Interactive rebase from here…**.
2. Untuk setiap commit pilih **pick**, **reword**, **squash**, **fixup** atau **drop**. Ubah urutan dengan tombol ↑ / ↓.
3. Klik **Start rebase**.
   *Yang terlihat:* *Rebase done*.
   *Kalau gagal:* bila berhenti karena konflik, selesaikan konfliknya (di bawah), lalu **Continue**.

### Tag

- **Tag** (panel kiri) atau **Create tag here…** pada sebuah commit. Ketik **Name** seperti `v1.0.0`. Isi **Message** membuat tag annotated; kosong membuat tag lightweight.
- Klik kanan tag untuk check out, **Push**, **Delete** di sini, atau **Delete … on** remote. **Push all tags** ada di menu Push.

### Stash

1. Klik **Stash** di toolbar.
2. Opsional: isi **Message**. Pilih **Include new (untracked) files**.
3. Klik **Stash**.
   *Yang terlihat:* *Changes stashed*, dan stash muncul di **Stashes**.

Klik sebuah stash untuk melihatnya; **Apply**, **Pop** (terapkan lalu hapus) dan **Delete** ada di detailnya dan di menu klik kanan. **Pop** di toolbar menerapkan stash terakhir.

### Remote

Klik **+ Remote** di panel kiri, ketik **Name** (misalnya `origin`) dan **URL**, lalu **Add remote**.

## Konflik

Saat merge, rebase, cherry-pick atau revert berhenti karena konflik, muncul bar *… in progress* dengan **Continue**, **Skip** dan **Abort**.

1. Klik baris **// WIP**. File yang konflik ada di **Conflicted files**.
2. Klik **Resolve** pada sebuah file.
   *Yang terlihat:* **A · ours** dan **B · theirs** berdampingan, dan **Output** di bawahnya.
3. Untuk setiap konflik, centang sisi yang Anda mau (atau keduanya), atau klik **All ours** / **All theirs**. Anda juga bisa mengedit output secara manual.
4. Klik **Save & mark resolved**.
5. Bila tidak ada konflik lagi, klik **Continue** di bar.
   *Kalau gagal:* **Abort** mengembalikan semuanya seperti sebelum operasi dimulai.

Menu klik kanan file juga punya **Take ours (current branch)** dan **Take theirs (incoming)**.

## GitHub

Dengan token GitHub, menu Git menampilkan dan membuka pull request untuk repositori yang remote-nya di github.com, dan `git` push, pull dan fetch lewat HTTPS ke github.com memakai token itu.

1. Klik **Connect GitHub** (di bawah daftar repositori atau di bawah panel branch).
2. Klik **Open github.com/settings/personal-access-tokens/new** lalu buat token:
   - fine-grained: untuk repositori Anda, **Contents** read & write, **Pull requests** read & write, **Commit statuses** dan **Checks** read;
   - atau classic: scope `repo`.
3. Tempel di **Token** lalu klik **Connect**.
   *Yang terlihat:* *GitHub connected as …*.
   *Kalau gagal:* pastikan token tersalin utuh dan belum kedaluwarsa.

Token disimpan terenkripsi di komputer ini. Untuk memutus, klik tombol GitHub lagi lalu konfirmasi.

### Pull request

- Bagian **Pull requests** menampilkan pull request yang terbuka. Klik salah satu untuk melihat deskripsi, **Checks** dan **Reviews**, lalu **Check out** branch-nya. Tombol ↻ memuat ulang daftar.
- **+ PR** (atau **Open a pull request…** pada branch) membuka *New pull request*: pilih branch yang akan di-merge dan targetnya, ketik **Title** dan **Description**, lalu **Create pull request**. Branch yang belum ada di GitHub di-push dulu.

## Meninjau perubahan agent

Sebelum meng-commit hasil kerja agent, Anda bisa memeriksanya per hunk:

1. Klik kanan agent lalu pilih **Review changes…** (atau lewat command palette, `Ctrl+K`, *Review changes of …*).
2. Untuk setiap perubahan pilih **Accept (stage)**, **Reject (undo in the file)** atau **Skip**.
3. Klik **Commit accepted** untuk meng-commit yang Anda terima.

Lihat [Jendela agent](action:help.open:tutorial:agent-window) untuk lebih lanjut.

## Terkait

- [Kunci SSH untuk push lewat SSH](action:help.open:tutorial:ssh)
- [Pemecahan masalah](action:help.open:tutorial:troubleshooting)
