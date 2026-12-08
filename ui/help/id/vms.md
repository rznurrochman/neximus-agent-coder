# Virtual machines

Jalankan virtual machine QEMU / KVM di komputer ini atau di server SSH yang disimpan: buat dari ISO atau cloud
image, lihat layarnya, buka konsol serial atau SSH-nya, dan kelola disk, snapshot, perangkat USB, port forward, dan
folder bersama.

[Buka Virtual machines](action:nav.vms)

## Fungsi menu ini

- Neximus menjalankan **QEMU** sendiri, di **This machine** atau di server **SSH** yang disimpan. libvirt tidak
  dibutuhkan untuk VM ini. VM yang dikelola libvirt (`virsh`, virt-manager) juga ditampilkan, dengan badge
  **libvirt**.
- Sebuah VM punya nama, vCPU, memori, disk (`qcow2` atau `raw`, di bus `virtio`, `sata` atau `nvme`), ISO di drive
  CD-nya, firmware **BIOS** atau **UEFI** (dengan **Secure Boot** bila perlu), dan **TPM 2.0** opsional.
- Jaringannya **NAT** (dengan port forward, misalnya port host `2222` ke port SSH `22` di guest), **Bridge**, atau
  **None**.
- Layar VM tampil di dalam Neximus (penampil VNC bawaan), di menu atau di jendelanya sendiri.
- **Templates** membuat VM Linux siap pakai dari cloud image resmi (Ubuntu, Debian, Arch, Fedora). cloud-init
  mengatur user, kata sandi atau kunci SSH Anda, nama host, dan paket.
- VM tetap berjalan saat Anda menutup Neximus atau memutus koneksi ke server. Lain kali, Neximus menemukannya lagi.

## Tampilan jendela

| Bagian | Isinya |
|---|---|
| Bar atas | Daftar host (**This machine** dan server SSH yang disimpan), statusnya, **Connect** / **Disconnect** (khusus server), tombol refresh, dan apa yang dimiliki host: `QEMU 10.1 · KVM · UEFI · TPM · libvirt · x86_64 · 16 CPUs · 31 GiB` |
| Daftar alat yang kurang | Di bawah bar atas, satu baris per alat yang belum ada (lihat di bawah) |
| **Virtual machines** (kiri) | Jumlahnya (`3 · 1 running`), **New VM**, **Templates**, **Add existing disk…**, kotak pencarian (*Search name, OS, state…*), dan satu kartu per VM |
| VM yang dipilih (kanan) | Nama, status, backend (**QEMU · run by Neximus** atau **libvirt**), tombol aksi, dan tab **Overview**, **Display**, **Console**, **Storage**, **Network**, **Settings** |

Kartu VM menampilkan titik berwarna (hijau berjalan, kuning dijeda, biru sibuk, abu-abu mati), nama (klik untuk
menampilkan VM-nya), status, badge **QEMU** atau **libvirt**, `2 vCPU · 2 GiB · Linux`, CPU dan memori saat ini, dan
tombol kecil: **Start** / **Shut down (ACPI)** / **Resume**, **Screen**, **Console**, dan **More** (⋯).

Di jendela yang sempit, daftar dan VM ditampilkan atas-bawah.

## Yang dibutuhkan komputer

| Untuk | Program | Periksa |
|---|---|---|
| Menjalankan VM | `qemu-system-x86_64` | [QEMU](action:help.open:dep:qemu) |
| Membuat, memperbesar, dan mengonversi disk | `qemu-img` | [qemu-img](action:help.open:dep:qemu-img) |
| VM yang cepat (akselerasi hardware) | akses ke `/dev/kvm` | [KVM](action:help.open:dep:kvm) |
| UEFI dan Secure Boot | firmware OVMF / edk2 | [OVMF](action:help.open:dep:ovmf) |
| TPM 2.0 (Windows 11) | `swtpm` | [swtpm](action:help.open:dep:swtpm) |
| ISO seed cloud-init (template) | `xorriso` (atau `genisoimage` / `mkisofs`) | [xorriso](action:help.open:dep:xorriso) |
| Folder bersama lewat virtiofs | `virtiofsd` | [virtiofsd](action:help.open:dep:virtiofsd) |
| Mengunduh image template | `curl` (atau `wget`) | [curl](action:help.open:dep:curl) |
| SSH ke VM | OpenSSH client | [OpenSSH](action:help.open:dep:ssh) |
| Konsol serial | `socat` (atau `python3`) di komputer ini | |
| VM libvirt | `libvirt` dan layanannya | [libvirt](action:help.open:dep:libvirt), [libvirtd](action:help.open:dep:libvirtd) |

Yang tetap jalan kalau sebuah alat tidak ada:
- tanpa `qemu-img`, Neximus menulis disk `qcow2` kosong sendiri dan memakai QEMU untuk memperbesar dan
  mengonversinya; mengembalikan snapshot VM yang mati butuh `qemu-img`;
- tanpa alat ISO, seed cloud-init diberikan ke VM sebagai drive FAT berlabel `cidata`, bukan ISO;
- tanpa `virtiofsd`, folder bersama memakai 9p;
- tanpa KVM, VM tetap jalan, tapi sangat lambat (emulasi software).

Tautan dependensi di atas menampilkan perintah pemasangan yang tepat untuk distribusi Anda.

## Menyiapkan komputer ini

### Langkah 1: pastikan CPU mendukung virtualisasi

```bash
grep -cE 'vmx|svm' /proc/cpuinfo
```

*Yang terlihat:* angka lebih besar dari `0`.

*Kalau gagal:* `0` berarti virtualisasi mati: nyalakan **Intel VT-x** / **AMD-V** (kadang disebut *SVM*) di
pengaturan BIOS / UEFI komputer Anda. Di dalam VM atau VPS murah, fitur ini mungkin tidak tersedia sama sekali.

### Langkah 2: pasang paket-paketnya

```bash
# Arch, CachyOS, Manjaro
sudo pacman -S qemu-desktop qemu-img edk2-ovmf swtpm libisoburn virtiofsd socat

# Debian, Ubuntu, Mint, Pop!_OS
sudo apt install qemu-system-x86 qemu-utils ovmf swtpm swtpm-tools xorriso virtiofsd socat

# Fedora
sudo dnf install qemu-system-x86 qemu-img edk2-ovmf swtpm swtpm-tools xorriso virtiofsd socat

# openSUSE
sudo zypper install qemu-x86 qemu-tools qemu-ovmf-x86_64 swtpm xorriso virtiofsd socat
```

Khusus untuk VM libvirt (virt-manager), tambahkan:

```bash
sudo pacman -S libvirt dnsmasq                                 # Arch
sudo apt install libvirt-daemon-system libvirt-clients         # Debian, Ubuntu
sudo dnf install libvirt                                       # Fedora
sudo zypper install libvirt                                    # openSUSE
```

Catatan:
- Di Arch, `xorriso` ada di paket `libisoburn`. `qemu-full` sebagai ganti `qemu-desktop` memasang semua emulator.
- Di rilis Debian / Ubuntu yang lebih lama, `virtiofsd` tidak punya paket sendiri, atau tidak ada: folder bersama
  lalu memakai 9p.

### Langkah 3: beri user Anda akses ke KVM

```bash
sudo usermod -aG kvm $USER
```

Lalu **log out dan log in lagi**, dan jalankan ulang Neximus.

Periksa:

```bash
ls -l /dev/kvm
id -nG
```

*Yang terlihat:* `/dev/kvm` milik grup `kvm`, dan `kvm` ada di daftar grup Anda. Di menu, bar atas menampilkan `KVM`.

*Kalau gagal:* kalau `/dev/kvm` tidak ada, muat modulnya: `sudo modprobe kvm_intel` (Intel) atau
`sudo modprobe kvm_amd` (AMD), lalu periksa langkah 1 lagi.

### Langkah 4: libvirt (hanya untuk VM libvirt)

```bash
sudo systemctl enable --now libvirtd.service
sudo usermod -aG libvirt $USER
```

Di Fedora, libvirt dipecah menjadi layanan-layanan kecil: `sudo systemctl enable --now virtqemud.socket
virtnetworkd.socket virtstoraged.socket`. Log out lalu log in untuk grup `libvirt`. Nyalakan jaringan default libvirt
sekali: `sudo virsh net-autostart default && sudo virsh net-start default`.

*Yang terlihat:* `virsh -c qemu:///system list --all` menampilkan VM milik libvirt (mungkin belum ada), dan bar atas
menampilkan `libvirt`.

## Memilih tempat VM berjalan

1. Buka **Virtual machines** di rail.
2. Di daftar host bagian atas, biarkan **This machine**, atau pilih server SSH yang disimpan. (Simpan server di
   [SSH](action:help.open:tutorial:ssh); hanya server SSH yang muncul, server FTP tidak.)
3. Untuk server, klik **Connect**. Kata sandi atau kunci yang disimpan langsung dipakai.
   - Pertama kali, Neximus bertanya *Trust this server?* dengan host key server: klik **OK** untuk terhubung.
   - *Host key changed* berarti kunci server bukan yang pernah dilihat: percayai hanya kalau Anda tahu sebabnya
     (server yang di-install ulang).
   *Yang terlihat:* status **ready** (setelah *connecting…* dan *looking for QEMU…*), alat-alat host di bar atas, dan
   VM milik host itu di daftar. Server yang terhubung punya tanda `●` setelah namanya di daftar host.
4. **Disconnect** menutup koneksi. VM di server tetap berjalan.
5. Tombol refresh (*Refresh (and look again for QEMU, libvirt and the tools)*) membaca ulang semuanya: pakai setelah
   memasang paket.

Setiap host punya VM sendiri: daftar hanya menampilkan VM dari host yang dipilih. Server butuh paket yang sama
dengan komputer ini (Langkah 2), dipasang di server itu. File VM-nya disimpan di `~/.local/share/neximus-vms/` di
server.

*Kalau gagal:* *not connected (error)* dan baris merah di bawah bar atas menyebut sebabnya (kata sandi salah, host
tidak ditemukan, port tertutup). Periksa servernya dengan **Test** di menu SSH.

## Daftar alat yang kurang

Di bawah bar atas, satu baris per alat yang tidak dimiliki host menjelaskan apa yang tidak jalan dan cara
memasangnya, misalnya:

| Baris | Artinya |
|---|---|
| *QEMU is not installed: Neximus cannot run VMs here* | Pasang [QEMU](action:help.open:dep:qemu) |
| */dev/kvm is not usable: VMs run without acceleration, slowly* | Langkah 3 di atas, lihat [KVM](action:help.open:dep:kvm) |
| *qemu-img is missing: …* | Disk tetap jalan; pasang [qemu-img](action:help.open:dep:qemu-img) untuk mengembalikan snapshot VM yang mati |
| *libvirt is not installed: the VMs of virt-manager are not listed* | Hanya penting kalau Anda memakai virt-manager |
| *libvirt: …* | libvirt terpasang tapi menjawab dengan error (biasanya: layanannya mati, atau Anda belum masuk grup `libvirt`) |
| *no UEFI firmware: VMs boot with BIOS only* | Pasang [OVMF](action:help.open:dep:ovmf) |
| *no TPM emulator (Windows 11 needs one)* | Pasang [swtpm](action:help.open:dep:swtpm) |
| *no ISO tool: cloud-init seeds are given as a FAT drive instead of an ISO* | Template tetap jalan; pasang [xorriso](action:help.open:dep:xorriso) untuk ISO seed |
| *virtiofsd is missing: shared folders use 9p* | Pasang [virtiofsd](action:help.open:dep:virtiofsd) untuk virtiofs |

Perintah di dalam kurung adalah perintah Arch. Di distribusi lain, pakai tautan dependensi (atau Langkah 2).
Setelah memasang, klik tombol refresh.

## Membuat VM dari ISO

1. Klik **New VM** (atau **+ New VM** di bar atas).
   *Yang terlihat:* dialog **New virtual machine**, dengan *On This machine. Its files go to …*.
2. Klik sebuah preset: **Linux**, **Windows 11**, **Windows 10**, atau **Other** (lihat tabel di bawah).
3. Ketik **Name** (awalnya `vm1`, `vm2`...).
4. **Install ISO (optional)**: klik tombol folder dan pilih ISO installer (misalnya dari `~/Downloads`). Di server,
   ketik path ISO di server itu.
   - Kalau nama filenya mengandung `win`, preset **Windows 11** dipakai (**Windows 10** kalau mengandung `win10`,
     `windows10`, atau `windows_10`).
   - Nama VM menjadi nama ISO-nya.
5. Periksa **Operating system**, **vCPUs**, dan **Memory (MiB)**. Baris di bawahnya menyebut apa yang dimiliki host,
   misalnya *This host: 16 CPUs, 31 GiB of memory, KVM.*
6. Disk: **New disk (GiB)**, **Format**-nya (**qcow2 (snapshots, grows as used)** atau **raw (fastest)**), dan
   **Bus**-nya (`virtio`, `sata`, atau `nvme`). Pilih `qcow2` kalau ingin snapshot.
7. **Firmware**: **BIOS (SeaBIOS)** atau **UEFI (OVMF)**, lalu **Secure Boot** (khusus UEFI) dan **TPM 2.0
   (swtpm)**. Baris di bawahnya menyebut firmware UEFI yang ditemukan.
8. **Network**: **NAT (user mode, port forwards)**, **Bridge** (ketik bridge milik host, bawaannya `br0`), atau
   **None**. Dengan NAT, biarkan **Forward SSH: host port** `2222` **→ guest 22** tercentang agar guest bisa
   dijangkau dengan SSH (port yang diusulkan pasti masih kosong).
9. **Display**: **Standard VGA**, **virtio-gpu**, **QXL**, atau **None (serial only)**.
10. Opsional: **Start with Neximus** menyalakan VM saat Neximus mulai (VM di komputer ini). Biarkan **Start it now**
    tercentang supaya langsung menyala.
11. Klik **Create**.
    *Yang terlihat:* VM di daftar, *making the disk…*, lalu *starting…*, lalu *running*. Buka tab **Display**:
    installer-nya boot.
12. Pasang sistemnya seperti di komputer sungguhan. VM boot dari disk dulu, dan dari CD kalau disk masih kosong, jadi
    ISO boleh dibiarkan; untuk mengeluarkannya, pakai **Storage › CD / DVD › Eject**.

| Preset | Yang diatur |
|---|---|
| **Linux** | Linux, 2 vCPU, 2048 MiB, disk `virtio` 32 GiB, BIOS, forward SSH aktif |
| **Windows 11** | Windows, 4 vCPU, 8192 MiB, disk `sata` 80 GiB, UEFI dengan Secure Boot, TPM 2.0, kartu jaringan `e1000e`, tanpa forward SSH |
| **Windows 10** | Windows, 4 vCPU, 4096 MiB, disk `sata` 64 GiB, BIOS, tanpa TPM, kartu jaringan `e1000e`, tanpa forward SSH |
| **Other** | OS lain, disk `sata`, tanpa forward SSH (sisanya tidak berubah) |

Windows mendapat disk SATA dan kartu jaringan `e1000e` karena installer-nya tidak membawa driver VirtIO sendiri:
disk dan jaringannya langsung terlihat tanpa driver tambahan.

Untuk SSH ke guest Linux yang dipasang dari ISO, pasang server SSH di guest (misalnya `openssh-server`) dan buat
user. Setelah itu **Console › SSH** bisa dipakai (lihat di bawah).

*Kalau gagal:* baris merah di bagian bawah dialog menyebut apa yang perlu diperbaiki:
- *Give the VM a disk, an existing disk image or an ISO.*
- *This host has 16 CPUs.* / *This host has 31 GiB of memory.*: minta lebih sedikit.
- *No UEFI firmware on this host* / *No Secure Boot UEFI firmware on this host*: pasang
  [OVMF](action:help.open:dep:ovmf), atau pilih BIOS.
- *TPM needs swtpm*: pasang [swtpm](action:help.open:dep:swtpm).
- *Host port 2222 is forwarded twice.*: setiap port host hanya bisa di-forward sekali.
- *QEMU is not installed* (saat Anda klik **New VM**): pasang [QEMU](action:help.open:dep:qemu), lalu klik tombol
  refresh.

### Jaringan bridge

Dengan **Bridge**, guest mendapat alamat dari jaringan Anda (dari router). Bridge-nya (misalnya `br0`) harus sudah
ada di host, dan bridge helper QEMU harus mengizinkannya:

```bash
echo 'allow br0' | sudo tee -a /etc/qemu/bridge.conf
```

Port forward hanya untuk NAT: guest yang di-bridge dijangkau lewat alamatnya sendiri.

## Menambah disk yang sudah ada

Untuk membuat VM dari image disk yang sudah Anda punya (`.qcow2`, `.img`, `.raw`):

1. Klik **Add existing disk…**.
   *Yang terlihat:* dialog **New VM for an existing disk** (ukuran disk baru `0`).
2. Di **…or an existing disk image (instead of a new disk)**, pilih filenya dengan tombol folder.
3. Atur sisanya seperti di atas lalu klik **Create**. File dipakai di tempatnya (tidak disalin).

Image VMDK, VDI, dan VHDX harus dikonversi dulu: `qemu-img convert -O qcow2 in.vmdk out.qcow2`.

## Membuat VM dari template (cloud image)

1. Klik **Templates**.
   *Yang terlihat:* dialog **New VM from a template**, dengan *Images are downloaded once into …*.
2. Pilih **Image**: **Ubuntu 24.04 LTS**, **Debian 13**, **Debian 12**, **Arch Linux**, atau **Fedora Cloud** (rilis
   Fedora terbaru). Image yang sudah ada di host ditandai *(downloaded)*.
3. Periksa **Name** dan **Host name** (misalnya `ubuntu-1`).
4. **User** adalah user bawaan image-nya (`ubuntu`, `debian`, `arch`, `fedora`); boleh diganti. User ini bisa memakai
   `sudo` tanpa kata sandi.
5. Cara masuk:
   - biarkan **Log in with my SSH key** tercentang: kunci publik Anda di `~/.ssh` dipasang (baris di bawahnya
     menyebut kunci-kuncinya);
   - dan/atau ketik **Password (optional)**: ini juga mengizinkan SSH dengan kata sandi.
   Tanpa keduanya, dialog menulis *Set a password or log in with an SSH key: else nobody can log in.* Belum punya
   kunci? Buat di [SSH Keys](action:nav.keys).
6. Opsional: **Packages to install (space separated)**, misalnya `git curl htop`.
7. Periksa **vCPUs**, **Memory (MiB)**, **Disk (GiB)**, dan **SSH port** (port host yang masih kosong, misalnya
   `2222`).
8. Biarkan **Start it when it is ready** tercentang, lalu klik **Create**.
   *Yang terlihat:* kartu di atas daftar dengan progress bar: *Downloading: 210 MB of 600 MB · 12 MB/s*, lalu
   *Making the disk…*, *Writing the cloud-init seed…*, dan *Ready. SSH: ssh -p 2222 ubuntu@127.0.0.1 (the first
   boot takes a minute or two)*. VM-nya menyala.
9. Tunggu satu-dua menit, lalu klik **Console › SSH** (atau **Network › SSH into the VM**).
   *Yang terlihat:* shell guest, sebagai user Anda.

Image diunduh sekali dan disimpan untuk VM berikutnya. **Cancel** menghentikan unduhan; bagian yang sudah terunduh
disimpan, dan unduhan berikutnya untuk image yang sama melanjutkannya. Dengan `qemu-img`, disk VM adalah disk `qcow2`
di atas image yang diunduh (tab Storage menulis `on noble-server-cloudimg-amd64.img`): jangan hapus image itu
selama VM masih memakainya. Tanpa `qemu-img`, disknya salinan penuh.

*Kalau gagal:*
- *The download failed: …*: periksa koneksi internet host, lalu coba lagi (unduhan dilanjutkan).
- *Neither curl nor wget is installed on this host*: pasang [curl](action:help.open:dep:curl).
- SSH menulis *Connection refused* tepat setelah VM menyala: cloud-init masih bekerja. Tunggu, atau lihat proses
  boot di **Console › Serial console**.

## Start, stop, dan aksi lainnya

Tombol di atas tab berubah sesuai status VM:

| Status | Tombol |
|---|---|
| mati | **Start**, **Start paused** (VM Neximus: CPU menunggu sampai Anda klik **Resume**, jadi layar bisa disambungkan dulu), **Clone**, **Delete** |
| berjalan | **Shut down** (tombol power ACPI: guest mati dengan rapi), **Pause** (CPU berhenti, RAM tetap), **Reset** (reset paksa), **Force stop** (cabut listrik) |
| dijeda | **Resume**, **Reset**, **Force stop** |

**Reset** dan **Force stop** bertanya dulu: yang belum disimpan guest akan hilang. Setelah **Shut down**, toast menulis
*Asked the guest to shut down (ACPI). If it does not, use Force stop.* (guest tanpa dukungan ACPI, atau yang masih di
menu boot, mengabaikannya).

Tombol **More** (⋯) di kartu punya aksi yang sama, ditambah **Screen**, **Console**, **Rename…**, dan **Delete…**
(Delete hanya jalan saat VM mati).

*Kalau gagal:* *NAME did not start: …* menampilkan error dari QEMU. Di komputer ini, tab **Overview** VM yang mati
menampilkan *Last lines of the QEMU log*. Yang sering muncul: *The disk … is missing.*, *The ISO … is missing (eject it
in Storage, or choose another).*, atau port host yang sudah dipakai program lain.

### Clone, rename, delete

- **Clone** (VM mati): ketik nama salinannya (bawaannya *web (copy)*). Disk-disknya disalin (instan di Btrfs atau XFS,
  yang berbagi blok). Salinannya mendapat alamat jaringan baru, port host yang masih kosong untuk port forward-nya, dan
  tanpa autostart.
- **Rename…** (di ⋯), atau ubah **Name** di tab **Settings**.
- **Delete** (VM mati): dialog **Delete NAME?** menampilkan file-file disk. **Keep the disk images** tercentang: VM,
  variabel UEFI, status TPM, dan log-nya dihapus, disk-disknya tetap ada. Hilangkan centangnya untuk ikut menghapus
  disk. Klik **Delete**.

## Tab Overview dan grafiknya

- Chip berisi hardware VM: `x86_64 · q35`, vCPU, memori, firmware, `TPM 2.0`, jaringan dan forward-nya
  (`NAT · 2222→22`), setiap disk dan ukurannya, ISO, folder bersama, `cloud-init`, `starts with Neximus`.
- Saat berjalan: `CPU 12% (48% of a host core)`, `RAM 1.2 GiB`, `disk ↓… ↑…`, `net ↓… ↑…`.
- Perintah SSH VM itu, misalnya `SSH: ssh -p 2222 ubuntu@127.0.0.1`, dan catatannya.
- Dua grafik 4 menit terakhir (satu titik tiap 2 detik): **CPU and memory** (*CPU % of its vCPUs*, *Memory MiB*) dan
  **Disk and network** (*Disk read*, *Disk write*, *Net in*, *Net out*).

Dengan NAT, QEMU tidak menghitung jaringan: Neximus memperkirakannya dari baca-tulis QEMU sendiri, karena itu ada
tanda `≈`. Grafik mulai terisi saat VM berjalan dan menu terbuka.

## Tab Display: layar VM

1. Nyalakan VM lalu buka **Display** (atau klik **Screen** di kartunya).
   *Yang terlihat:* layar guest. Baris di samping tombol menampilkan ukurannya dan jeda, misalnya
   `1280×800 · 2 ms · scancodes`.
2. Klik layarnya agar keyboard dan mouse masuk ke guest. Dengan `scancodes`, layout keyboard milik guest yang berlaku.
3. Tombol-tombolnya:
   - **Connect** / **Disconnect**: layar tersambung sendiri saat tab dibuka; sambungkan ulang di sini.
   - **Fit** / **1:1**: skalakan layar ke jendela, atau satu piksel per piksel.
   - **Ctrl+Alt+Del**: mengirim tiga tombol itu ke guest (kalau ditekan langsung, desktop Anda yang menangkapnya).
   - **Paste**: memberikan clipboard Anda ke guest. Butuh `spice-vdagent` berjalan di guest.
   - **Type clipboard**: mengetikkan isi clipboard sebagai tekanan tombol. Jalan di guest apa pun (installer, layar
     login), untuk teks ASCII biasa, paling banyak 4000 karakter.
   - **Pop out**: layar di jendelanya sendiri (lihat di bawah).
   - **Focus**: menyembunyikan daftar VM, bar atas, dan tombol aksi VM, supaya layarnya lebih besar. **Leave focus**
     memunculkannya lagi.

Clipboard juga ikut sendiri kalau guest menjalankan `spice-vdagent` (`sudo apt install spice-vdagent`, atau SPICE
guest tools di Windows): yang Anda salin di guest masuk ke clipboard Anda, dan clipboard Anda masuk ke guest saat layar
menerima keyboard.

**Pop out** membuka jendela *NAME — Neximus* dengan **Ctrl+Alt+Del**, **Fit / 1:1**, **Type clipboard**, dan
**Maximize**. Taruh di monitor lain; menutupnya tidak mematikan VM.

*Kalau gagal:*
- *The VM is not running.*: nyalakan VM-nya.
- *This VM has no display (Settings › Display): use its serial console.*
- *The screen is not reachable: …*: VM-nya berhenti, atau (libvirt) tidak punya layar VNC.
- VM libvirt yang meminta kata sandi: Neximus menanyakan **VNC password**.

## Tab Console: konsol serial dan SSH

**Serial console** (VM Neximus):

1. Nyalakan VM, buka **Console**, lalu klik **Serial console** (tombol **Console** di kartu melakukan keduanya).
   *Yang terlihat:* *Serial console of NAME — Ctrl+] leaves. Press Enter if the screen stays empty.*, pesan boot yang
   sudah tercetak, lalu prompt login.
2. Tekan `Enter` kalau belum ada apa-apa. `Ctrl+]` keluar; **Close** mengakhiri sesi; tombol salin menyalin
   (`Ctrl+Shift+C`).

Cloud image Linux mencetak proses boot dan login ke port serial (`ttyS0`). Sistem yang dipasang dari ISO belum tentu:
tambahkan `console=ttyS0` ke baris perintah kernel-nya, atau pakai tab Display. Windows tidak punya konsol serial.

**SSH**: klik **SSH** (atau **Network › SSH into the VM**). Perintah `ssh -p 2222 user@127.0.0.1` berjalan di tab itu
(lewat server dengan `-J` kalau VM berjalan di server). Pertama kali, Neximus menanyakan **SSH user** di guest
(template sudah mengaturnya); ubah nanti di **Settings › SSH user in the guest**.

*Kalau gagal:*
- *The serial console needs socat or python3 on this machine*: pasang `socat`.
- *Add a port forward to the guest's port 22 first (Network tab).*
- *Connection refused*: guest belum punya server SSH, atau masih boot.

## Tab Storage

### Disk

Setiap disk menampilkan `disk0`, format dan bus-nya, `40 GiB virtual · 3.1 GiB used`, file-nya, dan:

- **Grow…**: ketik ukuran baru dalam GiB (lebih besar dari sekarang). Bisa juga saat VM berjalan. Setelah itu
  perbesar partisinya di guest: `sudo growpart /dev/vda 1 && sudo resize2fs /dev/vda1` di Linux (cloud image
  melakukannya sendiri saat boot), Disk Management di Windows. Disk tidak bisa diperkecil di sini.
- **Convert…** (VM mati): `qcow2` ↔ `raw`. File baru dibuat di sebelah file lama, yang tetap disimpan: hapus sendiri
  setelah VM terbukti jalan.
- **Detach** (VM mati): melepas disk dari VM; file-nya tetap ada.

Di atas daftar: **New disk** (VM mati: disk VirtIO `qcow2` baru, ukuran dalam GiB) dan **Attach a disk file…** (VM
mati: file `.qcow2`, `.img`, atau `.raw`).

### CD / DVD

Barisnya menampilkan ISO di drive, atau `empty`. **Insert ISO…** memilih ISO, **Eject** mengosongkan drive. Di VM
yang berjalan, perubahannya langsung berlaku (*ISO inserted*, *Ejected*).

### Snapshot

Snapshot menyimpan kondisi disk (dan RAM kalau VM berjalan) supaya Anda bisa kembali ke kondisi itu. Snapshot butuh
disk `qcow2`.

1. Klik **Take snapshot** lalu biarkan atau ganti namanya (tanpa spasi), misalnya `snap-2026-11-16-10-30`.
   - VM yang **berjalan** ikut menyimpan RAM-nya. VM dijeda selama snapshot ditulis, dan setiap disk harus `qcow2`.
   - VM yang **mati** hanya menyimpan disk.
   *Yang terlihat:* snapshot di daftar, dengan tanggal, ukuran, dan *with RAM* atau *disks only*.
2. Untuk kembali:
   - **Revert**: VM kembali ke snapshot itu (ada konfirmasi dulu: perubahan sejak itu hilang). Untuk VM yang mati,
     ini butuh `qemu-img`.
   - **Start from it** (VM mati dan snapshot *with RAM*): menyalakan VM persis di kondisi snapshot, program-program
     masih terbuka.
3. Tombol tempat sampah menghapus snapshot. Tombol refresh membaca ulang daftarnya.

*Kalau gagal:* *Snapshots need a qcow2 disk.*: konversi disknya (Disk › **Convert…**). *A snapshot name has no
spaces.*

### Perangkat USB

Berikan perangkat USB milik host (flashdisk, HP, dongle) ke VM yang berjalan:

1. Nyalakan VM lalu buka **Storage**. Daftar **USB devices** menampilkan perangkat milik host (hub tidak
   ditampilkan); tombol refresh membaca ulang daftarnya.
2. Klik **Give to the VM** di sebelah perangkatnya.
   *Yang terlihat:* *… given to the VM*. Perangkat lepas dari host sampai Anda klik **Detach** atau VM mati.

*Kalau gagal:* QEMU berjalan sebagai user Anda dan harus bisa membaca dan menulis ke perangkatnya. Kalau tidak bisa,
dialog **USB access** menampilkan aturan udev untuk perangkat itu, seperti ini:

```bash
echo 'SUBSYSTEM=="usb", ATTR{idVendor}=="046d", ATTR{idProduct}=="c52b", MODE="0660", TAG+="uaccess"' | sudo tee /etc/udev/rules.d/50-neximus-vm.rules
sudo udevadm control --reload-rules
```

Jalankan dua perintah yang ditampilkan (dengan ID perangkat Anda), cabut perangkatnya, colok lagi, lalu klik **Give
to the VM** lagi.

## Tab Network

Baris pertama menjelaskan cara VM terhubung (NAT, bridge, atau tanpa jaringan).

### Port forward (NAT)

Port forward membuat sebuah port di guest bisa dijangkau dari host, di `127.0.0.1`.

1. Klik **Add** di sebelah **Port forwards**.
2. Ketik `port host:port guest`, misalnya:
   - `8080:80`: web server di guest bisa dibuka di `http://127.0.0.1:8080` dari host;
   - `udp 5353:53`: sebuah port UDP;
   - `0.0.0.0:8080:80`: terbuka untuk jaringan Anda, bukan hanya komputer ini.
3. Klik OK.
   *Yang terlihat:* `tcp 127.0.0.1:8080 → guest 80` di daftar. Di VM yang berjalan, langsung aktif (*Forward added
   (live)*).

Tombol tempat sampah menghapus forward (juga langsung). Forward ke port guest `22` ditandai `SSH`, dan **SSH into the
VM** memakainya. Untuk VM di server, port-nya terbuka di `127.0.0.1` milik server.

*Kalau gagal:* *Port forwards are for NAT (user-mode) networking.* *Host port … is forwarded twice.* *Write it as
host:guest, e.g. 8080:80*.

### Folder bersama

Bagikan folder host ke guest:

1. Klik **Share a folder…** lalu pilih foldernya (di server, ketik path-nya).
   *Yang terlihat:* foldernya, `→ /mnt/project (tag project)`, dan catatan *Shared over virtiofs* (atau 9p).
2. Jalankan ulang VM: folder bersama berlaku sejak start berikutnya.
3. Klik **Mount command**: perintahnya tersalin; jalankan di guest. Dengan virtiofs:

```bash
sudo mkdir -p /mnt/project && sudo mount -t virtiofs project /mnt/project
```

Dengan 9p (kalau virtiofsd tidak ada):

```bash
sudo mkdir -p /mnt/project && sudo mount -t 9p -o trans=virtio,version=9p2000.L,msize=262144 project /mnt/project
```

Agar terpasang setiap boot, tambahkan baris ini ke `/etc/fstab` di guest:

```bash
project /mnt/project virtiofs defaults,nofail 0 0
```

**Make read-only** / **Make writable** mengubah akses guest; **Remove** berhenti membagikan (keduanya berlaku sejak
start berikutnya). Mount tag diambil dari nama folder (1 sampai 31 huruf, angka, `_` atau `-`).

*Kalau gagal:* *Shared folders need virtiofsd or a QEMU built with 9p (virtio-9p-pci).*: pasang
[virtiofsd](action:help.open:dep:virtiofsd).

### Agen di dalam VM (sandbox)

Jalankan CLI agen di dalam VM, bukan di komputer Anda. Folder proyeknya dibagikan ke VM dan CLI-nya berjalan di sana
lewat SSH, di folder itu.

Sebelumnya: VM berjalan dengan port forward ke port guest `22`, SSH user-nya sudah diatur (template mengaturnya), user
itu bisa memakai `sudo` (untuk memasang folder), dan CLI agennya (misalnya Claude Code) sudah terpasang di guest.

1. Di **Agents in this VM (sandbox)**, setiap agen di Workspace menampilkan foldernya dan *shared → …* atau *not
   shared*. (Belum ada agen? Buat di [Workspace](action:nav.agents).)
2. Klik **Share its folder**, lalu jalankan ulang VM.
3. Klik **Run in the VM**.
   *Yang terlihat:* tab **Console**, sesi SSH di guest, di folder agen, menjalankan CLI-nya. Foldernya dipasang dulu
   kalau belum.

*Kalau gagal:* toast menyebut apa yang kurang: *… is not shared with …: add it in Network › Shared folders (then
restart the VM).*, *… has no port forward to its SSH port (22).*, *Set the SSH user of … (Settings tab).*

## Tab Settings

**Name**, **vCPUs**, **Memory (MiB)**, **OS**, **Firmware** (**BIOS** / **UEFI**), **Secure Boot**, **TPM 2.0**,
**Machine** (**q35 (modern)** atau **pc (i440fx, old guests)**), **Network** (**NAT** / **Bridge** / **None**),
**Bridge**, **Network card** (**Auto**, **virtio**, **e1000e**), **Display**, **SSH user in the guest**, **Start with
Neximus**, **More QEMU arguments** (misalnya `-device intel-hda -device hda-duplex` untuk suara), dan **Notes**. Klik
**Save**.

Pengaturan berlaku sejak start berikutnya. Saat menyimpan, Neximus memeriksa apakah host punya firmware UEFI dan swtpm
kalau Anda memintanya.

## VM libvirt

Kalau libvirt terpasang, VM-nya (`qemu:///system`, milik virt-manager) ada di daftar yang sama, dengan badge
**libvirt** di kartu dan **libvirt** di kepala VM. Ketik `libvirt` di kotak pencarian untuk menampilkan hanya VM itu.

- **Start**, **Shut down**, **Pause**, **Resume**, **Reset**, **Force stop** (`virsh destroy`), **Reboot**, dan
  **Autostart: on** / **Autostart: off** (menyala bersama host).
- **Display** menampilkan layar VNC-nya. VM yang hanya punya layar SPICE tidak ditampilkan: tambahkan perangkat
  grafis VNC di virt-manager, atau pakai virt-viewer.
- **Snapshots** adalah snapshot libvirt (*current* menandai yang sedang aktif).
- **Delete** meng-undefine VM (`virsh undefine`); hilangkan centang **Keep the disk images** untuk ikut menghapus
  storage volume-nya.
- Hardware, disk, jaringan, dan USB VM libvirt diatur di libvirt: virt-manager, atau `virsh edit NAME`. Konsol
  serialnya: `virsh console NAME` di terminal.

*Kalau gagal:* daftar alat yang kurang menampilkan *libvirt: …*. Biasanya: layanannya mati, atau Anda belum masuk grup
`libvirt` (Langkah 4, lalu log out dan log in).

## Lokasi file

| Apa | Di komputer ini | Di server |
|---|---|---|
| Sebuah VM (disk, variabel UEFI, status TPM, log) | `~/.local/share/neximus/vms/<id>/` | `~/.local/share/neximus-vms/<id>/` |
| Cloud image yang diunduh | `~/.local/share/neximus/vms/images/` | `~/.local/share/neximus-vms/images/` |

Dialog-dialognya menampilkan folder yang tepat (*Its files go to …*). `qemu.log` dan `serial.log` sebuah VM ada di
foldernya.

## Pemecahan masalah

| Masalah | Yang dilakukan |
|---|---|
| VM sangat lambat | KVM tidak terpakai: bar atas tidak menampilkan `KVM`. Periksa Langkah 1 dan Langkah 3 |
| *QEMU is not installed* | Pasang [QEMU](action:help.open:dep:qemu) di host itu, lalu klik tombol refresh |
| *NAME did not start: …* | Baca error-nya; di komputer ini, lihat *Last lines of the QEMU log* di **Overview** |
| *… is already running.* | VM sudah berjalan (mungkin dinyalakan sebelum Neximus dibuka ulang): klik tombol refresh |
| Port host sudah dipakai | Program atau VM lain memakainya: ubah forward-nya di **Network** |
| Layar hitam, *Connecting to the display…* | Tunggu proses boot, atau klik **Disconnect** lalu **Connect** di **Display** |
| Tombol keyboard masuk ke desktop, bukan ke guest | Klik layarnya dulu. Untuk Ctrl+Alt+Del pakai tombolnya |
| Konsol serial tetap kosong | Tekan `Enter`. Guest mungkin tidak memakai `ttyS0` (lihat tab Console) |
| SSH: *Connection refused* | Guest masih boot, atau belum punya server SSH. Periksa port forward ke `22` |
| *Connect to SERVER first.* | Pilih servernya lalu klik **Connect** |
| Windows 11: *This PC can't run Windows 11* | Pakai preset **Windows 11**: UEFI, Secure Boot, TPM 2.0, 8 GiB, 80 GiB |
| Bridge: VM tidak mau menyala | Bridge harus ada di host dan diizinkan di `/etc/qemu/bridge.conf` |
| USB: *QEMU cannot open …* | Tambahkan aturan udev dari dialog **USB access** |
| VM libvirt tidak muncul | Langkah 4, dan grup `libvirt` |

Selengkapnya di [Pemecahan masalah](action:help.open:tutorial:troubleshooting).

## Lihat juga

- [SSH dan SSH Keys](action:help.open:tutorial:ssh)
- [Remote Access](action:help.open:tutorial:remote-access)
- [Pemecahan masalah](action:help.open:tutorial:troubleshooting)
