# Kubernetes

Jelajahi cluster, baca log, buka shell di pod, edit dan terapkan YAML, teruskan port, pantau CPU dan memori, dan kelola release Helm — dengan kubectl dan helm.

[Buka Kubernetes](action:nav.k8s)

## Yang diperlukan

Menu ini menjalankan program **kubectl** dan **helm** di komputer ini. Ia berbicara dengan cluster persis seperti
keduanya di terminal, dengan kubeconfig dan kredensialnya.

- [Periksa kubectl](action:help.open:dep:kubectl) menampilkan cara memasangnya di distribusi Anda.
- [Periksa Helm](action:help.open:dep:helm) — hanya tab **Helm** yang memerlukannya.

Kalau salah satunya belum ada, menu memberi tahu di bagian atas beserta perintah pemasangannya. Setelah memasang, klik
**Check again** (atau ↻).

## Kubeconfig, context, dan namespace

Bilah di atas menentukan **di mana** semuanya terjadi:

| Pemilih | Fungsinya |
|---|---|
| **Kubeconfig** | *Default* adalah `$KUBECONFIG`, atau `~/.kube/config`. **+** menambah file kubeconfig lain (Neximus mengingat path-nya di komputer ini; file tidak disalin). Tombol tempat sampah melupakannya lagi. |
| **Context** | Cluster dan user yang dipakai. Kubeconfig Anda **tidak pernah diubah**: context diberikan ke setiap perintah (`--context`), jadi terminal lain tetap memakai context-nya sendiri. |
| **Namespace** | Satu namespace, atau **All namespaces**. Namespace bawaan sebuah context dipilih saat Anda pindah ke context itu. |
| **Auto-refresh** | Memuat ulang daftar setiap 5 detik (dan tab Metrics setiap 10 detik) selama menu tampil. |

## Cluster

Kolom kiri berisi jenis-jenis resource: Pods, Deployments, StatefulSets, DaemonSets, ReplicaSets, Jobs, CronJobs,
Services, Ingresses, ConfigMaps, Secrets, PVC, PV, Nodes, Namespaces, Events, dan CRD. Tabel menampilkan isi
`kubectl get` (ready, status, restart, umur...), dengan warna: hijau berarti baik, oranye perlu dilihat, merah gagal.
Klik judul kolom untuk mengurutkan; kotak filter menyisakan baris yang memuat semua kata yang Anda ketik.

Pilih sebuah baris: **deskripsinya** tampil di bawah, bersama aksi untuk jenisnya.

| Jenis | Aksi |
|---|---|
| semua jenis | **Describe**, **Events** (milik objek ini), **YAML** (membuka tab YAML), **Delete** (bertanya dulu) |
| Pods | **Logs**, **Shell**, **Port-forward…** |
| Deployments, StatefulSets | **Scale…**, **Restart** (rollout restart), **Rollout status**, **History**, **Undo…** |
| DaemonSets | **Restart**, **Rollout status**, **History**, **Undo…** |
| Services | **Port-forward…** |
| Secrets | **Data** (kunci, nilai disembunyikan) dan **Reveal values** (didekode dari base64) |
| ConfigMaps | **Data** |
| CRD | **Browse objects**: objek-objek jenis kustom itu masuk ke kolom kiri |
| Namespaces | **Use this namespace** |

Klik ganda membuka log sebuah pod, objek-objek sebuah CRD, atau pindah ke sebuah namespace.

## YAML

**YAML** pada sebuah objek memuatnya di sini (`kubectl get -o yaml`, tanpa managed fields). Edit, lalu:

- **Diff** — apa yang akan berubah kalau diterapkan (`kubectl diff`): baris `-` ada di cluster sekarang, baris `+`
  setelah apply.
- **Dry run** — API server memeriksa semuanya (validasi, admission) tanpa menyimpan apa pun.
- **Apply** — `kubectl apply` (bertanya dulu).

**New** memulai manifest kosong, **Open file…** / **Save as…** membaca dan menulis file. Beberapa dokumen yang
dipisah `---` boleh.

**From disk** menerapkan sebuah file, folder berisi manifest (**Subfolders** menambah `-R`), atau folder
**kustomization** (`-k`, tercentang sendiri kalau folder punya `kustomization.yaml`), dengan Diff / Dry run / Apply
yang sama.

## Logs

**Logs** pada sebuah pod membuka tab ini. Pilih **container**, lalu **Follow** (baris baru saat datang), **Previous**
(container sebelum restart terakhirnya: yang dicetak saat crash), **Timestamps**, dan berapa baris dari akhir. Kotak
**search** hanya menampilkan baris yang memuatnya. **Copy** menyalin baris yang tampil. 20 000 baris terakhir disimpan.

## Terminal

**Shell** pada pod yang berjalan membuka `kubectl exec -it` di tab terminal: bash kalau image-nya punya, kalau tidak sh
(atau perintah yang Anda ketik). Kalau ada beberapa container, Anda memilih satu dulu. Menutup tab mengakhiri shell-nya.

## Port-forwards

**Port-forward…** pada pod atau service menanyakan port di cluster dan port lokal (80 menjadi 8080 di lokal: port di
bawah 1024 perlu root). Tab ini mendaftar forward yang berjalan: **Open** membuka `http://localhost:PORT` di browser,
**Stop** menghentikannya. Anda juga bisa memulainya dari formulir di atas tab. Forward hanya mendengarkan di 127.0.0.1
dan **berhenti saat Neximus ditutup**. Kalau pod-nya hilang, forward memberi tahu bahwa ia berakhir.

## Metrics

CPU dan memori dari `kubectl top`: setiap node dengan bar (oranye di atas 75 %, merah di atas 90 %), dan 15 pod
tersibuk di namespace. Angka yang sama tampil di kolom **CPU** dan **Memory** tabel Pods dan Nodes.

`kubectl top` memerlukan **metrics-server** di cluster. Tanpanya menu memberi tahu dan menunjukkan cara memasangnya:

```bash
kubectl apply -f https://github.com/kubernetes-sigs/metrics-server/releases/latest/download/components.yaml
```

(Di cluster lokal kind atau minikube, metrics-server mungkin juga perlu `--kubelet-insecure-tls`.)

## Helm

Release di cluster (`helm list`, semua namespace atau hanya yang dipilih), termasuk yang gagal dan tertunda. Pilih
satu untuk:

- **Status**, **Values** (yang diberikan saat install / upgrade), **All values** (termasuk bawaan chart), **History**.
- **Upgrade…** — chart (`repo/chart`, folder, `.tgz`, atau `oci://`), versi, file values, dan values langsung (nilai
  saat ini sudah terisi), **Reuse values**.
- **Rollback…** — pilih revisi dari history.
- **Uninstall** — bertanya dulu.

**+ Install chart** memasang release baru (**Search…** mencari chart di repository Anda; **Create the namespace** kalau
belum ada). **Repositories…** mendaftar, menambah, menghapus, dan memperbarui repository chart (`helm repo`).

## Perlu diketahui

- Semuanya berjalan sebagai Anda: yang bisa dilakukan menu adalah yang boleh dilakukan user kubeconfig Anda (RBAC).
  "Not allowed (RBAC)" berarti cluster menolaknya.
- Cluster yang tidak menjawab menampilkan *The cluster does not answer* dengan pesan kubectl: periksa bahwa cluster
  berjalan dan context menunjuk ke sana.
- YAML yang diedit dan values langsung ditulis ke folder sementara pribadi (hanya Anda yang bisa membacanya) dan
  dihapus saat Neximus ditutup.
