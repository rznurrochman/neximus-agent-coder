# Command palette

Tekan Ctrl+K, ketik beberapa huruf, lalu tekan Enter untuk membuka menu mana pun, membuka, menjalankan, atau menghentikan agen mana pun, atau menjalankan sebuah aksi.

## Membukanya

- Tekan `Ctrl+K` di mana saja di Neximus, atau
- klik **Search…  Ctrl+K** di bilah atas, atau
- jalankan `neximus.AppImage --palette` (pasang ke sebuah tombol: [Hotkey global](action:help.open:tutorial:hotkey)).

*Yang terlihat:* kotak bertuliskan **Type a command, a menu or an agent…** dan daftar semua yang bisa dilakukannya.

## Memakainya

1. Ketik beberapa huruf. Daftar hanya menyisakan yang cocok: pertama entri yang mengandung ketikan Anda (makin awal
   di nama, makin atas), lalu entri yang memuat huruf-huruf Anda dengan urutan yang sama (`stmy` menemukan
   `Start My app`).
2. Bergerak dengan `↑` dan `↓`.
3. Tekan `Enter` (atau klik dua kali sebuah entri) untuk menjalankannya.
4. `Esc` menutup palette.

Baris di bawah menulis hal yang sama: `Enter runs · Esc closes · ↑↓ choose`. Daftar menampilkan paling banyak 60
entri: ketik lebih banyak untuk mempersempitnya.

## Isi daftarnya

### Menu dan aplikasi

| Entri | Fungsinya |
|---|---|
| `Go to <menu>` | Setiap menu, misalnya `Go to SSH`, `Go to Settings`. |
| `Add an agent` | Membuka **Add an agent**. |
| `Theme: Light / Dark / System` | Mengganti tema. |
| `Search agent history` | Mencari apa yang dicetak semua agen. |
| `Recorded sessions` | Rekaman semua agen, untuk diputar ulang. |
| `Plugins…` | Dialog plugin. Lihat [Plugin](action:help.open:tutorial:plugins). |
| `<plugin>: <aksi>` | Aksi yang ditambahkan plugin. |

### Untuk setiap agen

| Entri | Fungsinya |
|---|---|
| `Open <nama>` | Membuka jendelanya. |
| `Start <nama>` / `Stop <nama>` | Menjalankan atau menghentikan CLI-nya. |
| `Todos of <nama>` | Membuka tab **Todo**-nya. |
| `Open <nama> in VS Code` | Membuka foldernya di VS Code. |
| `Terminal in <nama>` | Tab terminal baru di foldernya. |
| `History of <nama>` | Mencari apa yang dicetaknya. |
| `Review changes of <nama>` | Me-review perubahan yang belum di-commit, hunk demi hunk. |
| `Parallel agent of <nama> (git worktree)` | Agen baru di branch baru dalam git worktree. |
| `<plugin>: <aksi> (<nama>)` | Aksi plugin untuk agen itu. |

## Contoh

- `ssh` + `Enter`: menu SSH.
- `stop my` + `Enter`: menghentikan **My app**.
- `review` + `↓` + `Enter`: me-review perubahan agen kedua di daftar.

Beberapa menu di daftar masih dibangun ulang di aplikasi native (Kubernetes, Redis & MongoDB, Debug, Quality):
membukanya hanya menampilkan placeholder.

Lebih lanjut tentang agen: [Jendela agen](action:help.open:tutorial:agent-window).
