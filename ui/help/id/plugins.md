# Plugin

Tambahkan aksi Anda sendiri ke command palette dan jalankan perintah Anda sendiri saat agen mulai, bekerja, menunggu Anda, atau berhenti, dengan sebuah file plugin.json kecil.

## Apa itu plugin

Plugin adalah sebuah folder di dalam folder `plugins` milik data Neximus, berisi file `plugin.json`:

```text
~/.local/share/neximus/plugins/
└── my-tools/
    ├── plugin.json
    └── on-exit.sh        (opsional: script yang dijalankan plugin)
```

Plugin bisa:

- menambah **aksi**: perintah yang Anda jalankan dari command palette (`Ctrl+K`), untuk seluruh aplikasi atau untuk satu agen;
- bereaksi pada **event** agen: perintah yang berjalan saat agen mulai, bekerja, menunggu Anda, keluar, atau dihentikan.

Perintahnya bisa baris shell apa saja: `sh`, `python3 script.py`, `node tool.js`, `notify-send ...`. Neximus
menjalankannya dengan `sh -c`.

> Plugin menjalankan perintah sebagai user Anda, dengan hak akses Anda. Tambahkan hanya plugin yang perintahnya Anda pahami.

## Membuat plugin pertama dari contoh

1. Tekan `Ctrl+K` untuk membuka command palette.
2. Ketik `plugins` lalu pilih **Plugins…**.
   *Yang terlihat:* dialog *Plugins* berisi path folder plugin dan daftar aksi (awalnya kosong: *No plugins yet*).
3. Klik **Add an example**.
   *Yang terlihat:* *Example plugin added: see the command palette*.
4. Tekan `Ctrl+K` lagi dan ketik `Example`.
   *Yang terlihat:* **Example: Disk usage of the agent folder (my-agent)** dan **Example: Git log (last 20) (my-agent)**
   untuk setiap agen Anda.
5. Pilih **Example: Disk usage of the agent folder** untuk satu agen.
   *Yang terlihat:* pesan seperti *Disk usage of the agent folder: 12M*.
6. Klik **Open the folder** di dialog *Plugins* untuk melihat `example/plugin.json` dan mengubahnya.

Contoh itu menulis file ini:

```json
{
  "name": "Example",
  "actions": [
    { "label": "Disk usage of the agent folder", "command": "du -sh . | cut -f1", "scope": "agent" },
    { "label": "Git log (last 20)", "command": "git log --oneline -20", "scope": "agent", "terminal": true }
  ],
  "events": {
    "agent.waiting": "command -v notify-send >/dev/null && notify-send \"$NEXIMUS_AGENT_NAME\" \"waits for you (example plugin)\" || true"
  }
}
```

## Format plugin.json

| Field | Jenis | Fungsinya |
|---|---|---|
| `name` | teks | Nama yang tampil di depan setiap aksi (`Example: ...`). Opsional: kalau tidak ada, nama folder yang dipakai |
| `actions` | daftar | Aksi-aksi plugin (lihat di bawah). Opsional |
| `events` | objek | Nama event → perintah (lihat di bawah). Opsional |

Setiap item `actions`:

| Field | Jenis | Fungsinya |
|---|---|---|
| `label` | teks, wajib | Nama di command palette |
| `command` | teks, wajib | Baris shell yang dijalankan |
| `scope` | `"agent"` atau `"global"` | `"agent"`: aksi muncul sekali per agen dan berjalan di folder agen itu. Selain itu (atau tanpa `scope`): satu aksi global yang berjalan di folder plugin |
| `terminal` | `true` / `false` | `true`: perintah berjalan di jendela terminal yang bisa Anda lihat dan ketiki. `false` (bawaan): berjalan di latar belakang dan baris output terakhirnya tampil sebagai pesan |

Aksi tanpa `label` atau `command` diabaikan. `plugin.json` yang bukan JSON valid juga diabaikan: plugin itu tidak
muncul sama sekali. Periksa dengan:

```bash
python3 -m json.tool ~/.local/share/neximus/plugins/my-tools/plugin.json
```

### Cara aksi dijalankan

- **Di latar belakang** (`"terminal"` tidak diisi): `sh -c "<command>"`. Kalau berhasil, baris terakhir yang
  dicetaknya tampil sebagai *Label: baris* (atau *Label: done* kalau tidak mencetak apa pun). Kalau gagal,
  *Label failed:* dan baris terakhir output error-nya.
- **Di terminal** (`"terminal": true`): login shell Anda (`$SHELL -l -c`) menjalankannya di jendela bernama sesuai
  aksinya. Di akhir tercetak *[neximus] done, exit 0* (atau exit code lain). **Close** mengakhirinya.
- **Folder:** aksi agen berjalan di folder agen; aksi global di folder plugin.

## Event

Taruh perintah di bawah `events`. Setiap key adalah nama event, setiap nilai adalah perintah yang dijalankan:

| Event | Kapan |
|---|---|
| `agent.started` | CLI agen mulai berjalan (sebelumnya berhenti atau sudah keluar) |
| `agent.working` | agen mulai mencetak output (sedang bekerja) |
| `agent.waiting` | agen selesai bekerja dan menunggu jawaban Anda (*your turn*) |
| `agent.exited` | CLI agen keluar sendiri |
| `agent.stopped` | agen dimatikan |

Perintah event berjalan di latar belakang, di folder plugin, dengan `sh -c`. Output-nya tidak ditampilkan di mana pun:
tulis ke file atau pakai `notify-send` kalau ingin melihat sesuatu. Satu plugin bisa punya satu perintah per event.

## Variabel lingkungan

Setiap perintah (aksi dan event) menerima:

| Variabel | Nilai |
|---|---|
| `NEXIMUS_DATA_DIR` | Folder data Neximus, misalnya `/home/anda/.local/share/neximus` |

Aksi agen dan perintah event juga menerima:

| Variabel | Nilai |
|---|---|
| `NEXIMUS_AGENT_ID` | id agen |
| `NEXIMUS_AGENT_NAME` | Nama agen |
| `NEXIMUS_AGENT_FOLDER` | Folder agen |
| `NEXIMUS_AGENT_TYPE` | Jenis agen, misalnya `claude`, `codex`, `gemini` |

## Contoh lengkap

Plugin ini menambah satu aksi global, satu aksi agen di terminal, dan log setiap agen yang keluar.

1. Buat foldernya:

```bash
mkdir -p ~/.local/share/neximus/plugins/my-tools
```

2. Tulis `~/.local/share/neximus/plugins/my-tools/plugin.json`:

```json
{
  "name": "My tools",
  "actions": [
    { "label": "Free disk space", "command": "df -h --output=avail / | tail -1", "scope": "global" },
    { "label": "Run the tests", "command": "npm test", "scope": "agent", "terminal": true }
  ],
  "events": {
    "agent.exited": "./on-exit.sh",
    "agent.waiting": "notify-send \"$NEXIMUS_AGENT_NAME\" \"is waiting for you\""
  }
}
```

3. Tulis `~/.local/share/neximus/plugins/my-tools/on-exit.sh`:

```bash
#!/bin/sh
echo "$(date -Is) $NEXIMUS_AGENT_NAME exited in $NEXIMUS_AGENT_FOLDER" >> "$NEXIMUS_DATA_DIR/plugins/my-tools/exits.log"
```

4. Jadikan executable:

```bash
chmod +x ~/.local/share/neximus/plugins/my-tools/on-exit.sh
```

5. Tekan `Ctrl+K` dan ketik `My tools`.
   *Yang terlihat:* **My tools: Free disk space** dan, untuk setiap agen, **My tools: Run the tests (nama agen)**.
   *Kalau gagal:* tidak muncul apa-apa: periksa JSON-nya (lihat di atas) dan pastikan nama filenya persis `plugin.json`.

`notify-send` ada di paket `libnotify` (Arch: `libnotify`, Debian/Ubuntu: `libnotify-bin`, Fedora: `libnotify`,
openSUSE: `libnotify-tools`).

## Memuat ulang

Tidak ada yang perlu dimuat ulang. Neximus membaca file `plugin.json` lagi setiap kali dibutuhkan: setiap kali command
palette dibuka dan setiap kali ada event. Simpan filenya, lalu buka palette lagi.

Untuk menghapus plugin, hapus foldernya.

## Terkait

- [Command palette](action:help.open:tutorial:palette)
- [Lokasi data](action:help.open:tutorial:troubleshooting)
