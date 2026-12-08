# Virtual machines

Run QEMU / KVM virtual machines on this machine or on a saved SSH server: make them from an ISO or a cloud image, see
their screen, open their serial console or SSH, and manage disks, snapshots, USB devices, port forwards and shared
folders.

[Open Virtual machines](action:nav.vms)

## What the menu does

- Neximus starts **QEMU** itself, on **This machine** or on a saved **SSH** server. libvirt is not needed for these
  VMs. The VMs that libvirt manages (`virsh`, virt-manager) are listed too, with a **libvirt** badge.
- A VM has a name, vCPUs, memory, disks (`qcow2` or `raw`, on a `virtio`, `sata` or `nvme` bus), an ISO in its CD
  drive, **BIOS** or **UEFI** firmware (with **Secure Boot** if you want), and an optional **TPM 2.0**.
- The network is **NAT** (with port forwards, e.g. host port `2222` to the guest's SSH port `22`), a **Bridge**, or
  **None**.
- The screen of a VM is shown in Neximus (a built-in VNC viewer), in the menu or in a window of its own.
- **Templates** make a ready Linux VM from an official cloud image (Ubuntu, Debian, Arch, Fedora). cloud-init sets
  the user, the password or your SSH key, the host name and packages.
- A VM keeps running when you close Neximus or disconnect from the server. The next time, Neximus finds it again.

## The window

| Part | What it is |
|---|---|
| The top bar | The host list (**This machine** and your saved SSH servers), its status, **Connect** / **Disconnect** (servers only), the refresh button, and what the host has: `QEMU 10.1 · KVM · UEFI · TPM · libvirt · x86_64 · 16 CPUs · 31 GiB` |
| The missing-tools list | Under the top bar, one line per missing tool (see below) |
| **Virtual machines** (left) | The count (`3 · 1 running`), **New VM**, **Templates**, **Add existing disk…**, the search box (*Search name, OS, state…*), and a card per VM |
| The VM shown (right) | Its name, state, backend (**QEMU · run by Neximus** or **libvirt**), the action buttons, and the tabs **Overview**, **Display**, **Console**, **Storage**, **Network**, **Settings** |

A VM card shows a coloured dot (green running, amber paused, blue busy, grey stopped), the name (click it to show the
VM), the state, a **QEMU** or **libvirt** badge, `2 vCPU · 2 GiB · Linux`, the live CPU and memory, and small
buttons: **Start** / **Shut down (ACPI)** / **Resume**, **Screen**, **Console** and **More** (⋯).

On a narrow window the list and the VM are shown one over the other.

## What a machine needs

| For | Program | Check |
|---|---|---|
| Running VMs | `qemu-system-x86_64` | [QEMU](action:help.open:dep:qemu) |
| Making, growing and converting disks | `qemu-img` | [qemu-img](action:help.open:dep:qemu-img) |
| Fast VMs (hardware acceleration) | access to `/dev/kvm` | [KVM](action:help.open:dep:kvm) |
| UEFI and Secure Boot | OVMF / edk2 firmware | [OVMF](action:help.open:dep:ovmf) |
| TPM 2.0 (Windows 11) | `swtpm` | [swtpm](action:help.open:dep:swtpm) |
| Cloud-init seed ISOs (templates) | `xorriso` (or `genisoimage` / `mkisofs`) | [xorriso](action:help.open:dep:xorriso) |
| Shared folders over virtiofs | `virtiofsd` | [virtiofsd](action:help.open:dep:virtiofsd) |
| Downloading template images | `curl` (or `wget`) | [curl](action:help.open:dep:curl) |
| SSH into a VM | the OpenSSH client | [OpenSSH](action:help.open:dep:ssh) |
| The serial console | `socat` (or `python3`) on this machine | |
| libvirt VMs | `libvirt` and its service | [libvirt](action:help.open:dep:libvirt), [libvirtd](action:help.open:dep:libvirtd) |

What still works when a tool is missing:
- without `qemu-img`, Neximus writes empty `qcow2` disks itself and uses QEMU to grow and convert them; reverting a
  snapshot of a stopped VM needs `qemu-img`;
- without an ISO tool, the cloud-init seed is given to the VM as a FAT drive labelled `cidata` instead of an ISO;
- without `virtiofsd`, shared folders use 9p;
- without KVM, VMs run, but very slowly (software emulation).

The dependency links above show the exact install command for your distribution.

## Prepare this machine

### Step 1: check that the CPU supports virtualization

```bash
grep -cE 'vmx|svm' /proc/cpuinfo
```

*You should see:* a number greater than `0`.

*If it fails:* `0` means virtualization is off: turn on **Intel VT-x** / **AMD-V** (sometimes called *SVM*) in the
BIOS / UEFI setup of your computer. Inside a VM or a cheap VPS it may not be available at all.

### Step 2: install the packages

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

Only for the VMs of libvirt (virt-manager), add:

```bash
sudo pacman -S libvirt dnsmasq                                 # Arch
sudo apt install libvirt-daemon-system libvirt-clients         # Debian, Ubuntu
sudo dnf install libvirt                                       # Fedora
sudo zypper install libvirt                                    # openSUSE
```

Notes:
- On Arch, `xorriso` comes in the `libisoburn` package. `qemu-full` instead of `qemu-desktop` installs every
  emulator.
- On older Debian / Ubuntu releases `virtiofsd` has no package of its own, or is missing: shared folders then use 9p.

### Step 3: give your user access to KVM

```bash
sudo usermod -aG kvm $USER
```

Then **log out and log in again**, and restart Neximus.

Check:

```bash
ls -l /dev/kvm
id -nG
```

*You should see:* `/dev/kvm` belongs to the group `kvm`, and `kvm` is in the list of your groups. In the menu, the
top bar shows `KVM`.

*If it fails:* if `/dev/kvm` does not exist, load the module: `sudo modprobe kvm_intel` (Intel) or
`sudo modprobe kvm_amd` (AMD), and check step 1 again.

### Step 4: libvirt (only for libvirt VMs)

```bash
sudo systemctl enable --now libvirtd.service
sudo usermod -aG libvirt $USER
```

On Fedora, libvirt is split into small services: `sudo systemctl enable --now virtqemud.socket virtnetworkd.socket
virtstoraged.socket`. Log out and in for the `libvirt` group. Start libvirt's default network once:
`sudo virsh net-autostart default && sudo virsh net-start default`.

*You should see:* `virsh -c qemu:///system list --all` lists the VMs of libvirt (maybe none yet), and the top bar
shows `libvirt`.

## Choose where the VMs run

1. Open **Virtual machines** in the rail.
2. In the host list at the top, keep **This machine**, or pick a saved SSH server. (Save servers in
   [SSH](action:help.open:tutorial:ssh); only SSH servers are listed, FTP ones are not.)
3. For a server, click **Connect**. The saved password or key is used.
   - The first time, Neximus asks *Trust this server?* with the server's host key: click **OK** to connect.
   - *Host key changed* means the server's key is not the one seen before: trust it only if you know why (a
     reinstalled server).
   *You should see:* the status **ready** (after *connecting…* and *looking for QEMU…*), the tools of the host in the
   top bar, and the VMs of that host in the list. A connected server has a `●` after its name in the host list.
4. **Disconnect** closes the connection. The VMs on the server keep running.
5. The refresh button (*Refresh (and look again for QEMU, libvirt and the tools)*) reads everything again: use it
   after installing a package.

Each host has its own VMs: the list shows only the VMs of the host chosen. A server needs the same packages as this
machine (Step 2), installed on the server. Its VM files go to `~/.local/share/neximus-vms/` on the server.

*If it fails:* *not connected (error)* and a red line under the top bar give the reason (wrong password, host not
found, port closed). Check the server with **Test** in the SSH menu.

## The missing-tools list

Under the top bar, a line per tool the host lacks says what does not work and how to install it, for example:

| Line | Meaning |
|---|---|
| *QEMU is not installed: Neximus cannot run VMs here* | Install [QEMU](action:help.open:dep:qemu) |
| */dev/kvm is not usable: VMs run without acceleration, slowly* | Step 3 above, see [KVM](action:help.open:dep:kvm) |
| *qemu-img is missing: …* | Disks still work; install [qemu-img](action:help.open:dep:qemu-img) to revert snapshots of a stopped VM |
| *libvirt is not installed: the VMs of virt-manager are not listed* | Only matters if you use virt-manager |
| *libvirt: …* | libvirt is installed but answered with an error (often: the service is not running, or you are not in the `libvirt` group) |
| *no UEFI firmware: VMs boot with BIOS only* | Install [OVMF](action:help.open:dep:ovmf) |
| *no TPM emulator (Windows 11 needs one)* | Install [swtpm](action:help.open:dep:swtpm) |
| *no ISO tool: cloud-init seeds are given as a FAT drive instead of an ISO* | Templates still work; install [xorriso](action:help.open:dep:xorriso) for a seed ISO |
| *virtiofsd is missing: shared folders use 9p* | Install [virtiofsd](action:help.open:dep:virtiofsd) for virtiofs |

The command in brackets is the Arch one. On another distribution, use the dependency links (or Step 2). After
installing, click the refresh button.

## Create a VM from an ISO

1. Click **New VM** (or **+ New VM** in the top bar).
   *You should see:* the dialog **New virtual machine**, with *On This machine. Its files go to …*.
2. Click a preset: **Linux**, **Windows 11**, **Windows 10** or **Other** (see the table below).
3. Type a **Name** (it starts as `vm1`, `vm2`...).
4. **Install ISO (optional)**: click the folder button and pick the installer ISO (e.g. from `~/Downloads`). On a
   server, type the path of the ISO on the server.
   - When the file name contains `win`, the **Windows 11** preset is applied (**Windows 10** when it contains
     `win10`, `windows10` or `windows_10`).
   - The name of the VM becomes the name of the ISO.
5. Check **Operating system**, **vCPUs** and **Memory (MiB)**. The line below says what the host has, e.g. *This
   host: 16 CPUs, 31 GiB of memory, KVM.*
6. The disk: **New disk (GiB)**, its **Format** (**qcow2 (snapshots, grows as used)** or **raw (fastest)**) and its
   **Bus** (`virtio`, `sata` or `nvme`). Keep `qcow2` if you want snapshots.
7. **Firmware**: **BIOS (SeaBIOS)** or **UEFI (OVMF)**, then **Secure Boot** (UEFI only) and **TPM 2.0 (swtpm)**.
   The line below says which UEFI firmware was found.
8. **Network**: **NAT (user mode, port forwards)**, **Bridge** (type the bridge of the host, `br0` by default) or
   **None**. With NAT, keep **Forward SSH: host port** `2222` **→ guest 22** ticked to reach the guest with SSH (the
   port proposed is a free one).
9. **Display**: **Standard VGA**, **virtio-gpu**, **QXL**, or **None (serial only)**.
10. Optional: **Start with Neximus** starts the VM when Neximus starts (VMs of this machine). Keep **Start it now**
    ticked to start it at once.
11. Click **Create**.
    *You should see:* the VM in the list, *making the disk…*, then *starting…*, then *running*. Open the
    **Display** tab: the installer boots.
12. Install the system as on a real computer. The VM boots from its disk first and from the CD when the disk is
    empty, so you can leave the ISO in; to remove it, use **Storage › CD / DVD › Eject**.

| Preset | What it sets |
|---|---|
| **Linux** | Linux, 2 vCPUs, 2048 MiB, 32 GiB `virtio` disk, BIOS, SSH forward on |
| **Windows 11** | Windows, 4 vCPUs, 8192 MiB, 80 GiB `sata` disk, UEFI with Secure Boot, TPM 2.0, an `e1000e` network card, no SSH forward |
| **Windows 10** | Windows, 4 vCPUs, 4096 MiB, 64 GiB `sata` disk, BIOS, no TPM, an `e1000e` network card, no SSH forward |
| **Other** | Other OS, a `sata` disk, no SSH forward (the rest unchanged) |

Windows gets a SATA disk and an `e1000e` network card because its installer has no VirtIO drivers of its own: it sees
the disk and the network without extra drivers.

For SSH into a Linux guest installed from an ISO, install the SSH server in the guest (e.g. `openssh-server`) and
create a user. Then **Console › SSH** works (see below).

*If it fails:* the red line at the bottom of the dialog says what to fix:
- *Give the VM a disk, an existing disk image or an ISO.*
- *This host has 16 CPUs.* / *This host has 31 GiB of memory.*: ask for less.
- *No UEFI firmware on this host* / *No Secure Boot UEFI firmware on this host*: install
  [OVMF](action:help.open:dep:ovmf), or choose BIOS.
- *TPM needs swtpm*: install [swtpm](action:help.open:dep:swtpm).
- *Host port 2222 is forwarded twice.*: each host port can be forwarded once.
- *QEMU is not installed* (when you click **New VM**): install [QEMU](action:help.open:dep:qemu), then click the
  refresh button.

### Bridge networking

With **Bridge**, the guest gets an address of your network from your router. The bridge (e.g. `br0`) must exist on
the host, and QEMU's bridge helper must allow it:

```bash
echo 'allow br0' | sudo tee -a /etc/qemu/bridge.conf
```

Port forwards are for NAT only: a bridged guest is reached at its own address.

## Add an existing disk

To make a VM for a disk image you already have (`.qcow2`, `.img`, `.raw`):

1. Click **Add existing disk…**.
   *You should see:* the dialog **New VM for an existing disk** (the new disk size is `0`).
2. In **…or an existing disk image (instead of a new disk)**, pick the file with the folder button.
3. Set the rest as above and click **Create**. The file is used where it is (not copied).

VMDK, VDI and VHDX images must be converted first: `qemu-img convert -O qcow2 in.vmdk out.qcow2`.

## Create a VM from a template (cloud image)

1. Click **Templates**.
   *You should see:* the dialog **New VM from a template**, with *Images are downloaded once into …*.
2. Pick the **Image**: **Ubuntu 24.04 LTS**, **Debian 13**, **Debian 12**, **Arch Linux** or **Fedora Cloud** (the
   latest Fedora release). An image already on the host shows *(downloaded)*.
3. Check the **Name** and the **Host name** (e.g. `ubuntu-1`).
4. The **User** is the image's usual one (`ubuntu`, `debian`, `arch`, `fedora`); change it if you like. It can use
   `sudo` without a password.
5. How you log in:
   - keep **Log in with my SSH key** ticked: your public keys of `~/.ssh` are installed (the line below lists them);
   - and/or type a **Password (optional)**: it also allows SSH with a password.
   With neither, the dialog says *Set a password or log in with an SSH key: else nobody can log in.* No key yet?
   Make one in [SSH Keys](action:nav.keys).
6. Optional: **Packages to install (space separated)**, e.g. `git curl htop`.
7. Check **vCPUs**, **Memory (MiB)**, **Disk (GiB)** and the **SSH port** (a free host port, e.g. `2222`).
8. Keep **Start it when it is ready** ticked, and click **Create**.
   *You should see:* a card above the list with a progress bar: *Downloading: 210 MB of 600 MB · 12 MB/s*, then
   *Making the disk…*, *Writing the cloud-init seed…*, and *Ready. SSH: ssh -p 2222 ubuntu@127.0.0.1 (the first
   boot takes a minute or two)*. The VM starts.
9. Wait a minute or two, then click **Console › SSH** (or **Network › SSH into the VM**).
   *You should see:* the shell of the guest, as your user.

The image is downloaded once and kept for the next VMs. **Cancel** stops the download; what was downloaded is kept,
and the next download of the same image resumes it. With `qemu-img`, the VM's disk is a `qcow2` disk on top of the
downloaded image (the Storage tab shows `on noble-server-cloudimg-amd64.img`): do not delete the image while the VM
uses it. Without `qemu-img` the disk is a full copy.

*If it fails:*
- *The download failed: …*: check the internet connection of the host, then try again (it resumes).
- *Neither curl nor wget is installed on this host*: install [curl](action:help.open:dep:curl).
- SSH says *Connection refused* right after the start: cloud-init is still working. Wait, or watch the boot in
  **Console › Serial console**.

## Start, stop and the other actions

The buttons over the tabs change with the state of the VM:

| State | Buttons |
|---|---|
| stopped | **Start**, **Start paused** (Neximus VMs: the CPUs wait until you click **Resume**, so you can connect the screen first), **Clone**, **Delete** |
| running | **Shut down** (the ACPI power button: the guest shuts down cleanly), **Pause** (the CPUs stop, the RAM stays), **Reset** (hard reset), **Force stop** (pull the plug) |
| paused | **Resume**, **Reset**, **Force stop** |

**Reset** and **Force stop** ask first: what the guest did not save is lost. After **Shut down** a toast says *Asked
the guest to shut down (ACPI). If it does not, use Force stop.* (a guest without ACPI support, or sitting in its boot
menu, ignores it).

The **More** button (⋯) of a card has the same actions, plus **Screen**, **Console**, **Rename…** and **Delete…**
(Delete works when the VM is stopped).

*If it fails:* *NAME did not start: …* gives QEMU's error. On this machine, the **Overview** tab of a stopped VM
shows *Last lines of the QEMU log*. Common ones: *The disk … is missing.*, *The ISO … is missing (eject it in
Storage, or choose another).*, a host port already used by another program.

### Clone, rename, delete

- **Clone** (VM stopped): type the name of the copy (*web (copy)* by default). The disks are copied (instant on Btrfs
  or XFS, which share the blocks). The copy gets a new network address, free host ports for its port forwards, and no
  autostart.
- **Rename…** (in ⋯), or change **Name** in the **Settings** tab.
- **Delete** (VM stopped): the dialog **Delete NAME?** lists the disk files. **Keep the disk images** is ticked: the
  VM, its UEFI variables, TPM state and logs are removed, the disks stay. Untick it to remove the disks too. Click
  **Delete**.

## The Overview tab and the graphs

- Chips with the VM's hardware: `x86_64 · q35`, vCPUs, memory, firmware, `TPM 2.0`, the network and its forwards
  (`NAT · 2222→22`), each disk and its size, the ISO, shared folders, `cloud-init`, `starts with Neximus`.
- While it runs: `CPU 12% (48% of a host core)`, `RAM 1.2 GiB`, `disk ↓… ↑…`, `net ↓… ↑…`.
- The SSH command of the VM, e.g. `SSH: ssh -p 2222 ubuntu@127.0.0.1`, and its notes.
- Two graphs of the last 4 minutes (a point every 2 seconds): **CPU and memory** (*CPU % of its vCPUs*, *Memory
  MiB*) and **Disk and network** (*Disk read*, *Disk write*, *Net in*, *Net out*).

With NAT, QEMU does not count the network: Neximus estimates it from QEMU's own reads and writes, hence the `≈`.
The graphs start when the VM runs and the menu is open.

## The Display tab: the screen of the VM

1. Start the VM and open **Display** (or click **Screen** on its card).
   *You should see:* the screen of the guest. The line next to the buttons shows its size and the delay, e.g.
   `1280×800 · 2 ms · scancodes`.
2. Click the screen to give it the keyboard and mouse. With `scancodes`, the guest's own keyboard layout applies.
3. The buttons:
   - **Connect** / **Disconnect**: the screen connects by itself when the tab opens; reconnect here.
   - **Fit** / **1:1**: scale the screen to the window, or one pixel per pixel.
   - **Ctrl+Alt+Del**: sends the three keys to the guest (your desktop would catch them otherwise).
   - **Paste**: gives your clipboard to the guest. It needs `spice-vdagent` running in the guest.
   - **Type clipboard**: types your clipboard as key presses. It works in any guest (an installer, a login prompt),
     for plain ASCII text, 4000 characters at most.
   - **Pop out**: the screen in a window of its own (see below).
   - **Focus**: hides the VM list, the top bar and the VM's action buttons, for a bigger screen. **Leave focus**
     brings them back.

The clipboard also follows by itself when the guest runs `spice-vdagent` (`sudo apt install spice-vdagent`, or the
SPICE guest tools on Windows): what you copy in the guest lands in your clipboard, and your clipboard goes to the
guest when the screen gets the keyboard.

**Pop out** opens a window *NAME — Neximus* with **Ctrl+Alt+Del**, **Fit / 1:1**, **Type clipboard** and
**Maximize**. Put it on another monitor; closing it does not stop the VM.

*If it fails:*
- *The VM is not running.*: start it.
- *This VM has no display (Settings › Display): use its serial console.*
- *The screen is not reachable: …*: the VM stopped, or (libvirt) it has no VNC display.
- A libvirt VM that asks for a password: Neximus asks for the **VNC password**.

## The Console tab: serial console and SSH

**Serial console** (Neximus VMs):

1. Start the VM, open **Console** and click **Serial console** (the **Console** button of a card does both).
   *You should see:* *Serial console of NAME — Ctrl+] leaves. Press Enter if the screen stays empty.*, the boot
   messages printed so far, then a login prompt.
2. Press `Enter` if nothing shows. `Ctrl+]` leaves; **Close** ends the session; the copy button copies
   (`Ctrl+Shift+C`).

Linux cloud images print their boot and a login on the serial port (`ttyS0`). A system installed from an ISO may not:
add `console=ttyS0` to its kernel command line, or use the Display tab. Windows has no serial console.

**SSH**: click **SSH** (or **Network › SSH into the VM**). It runs `ssh -p 2222 user@127.0.0.1` in the tab (through
the server with `-J` when the VM runs on a server). The first time, Neximus asks for the **SSH user** in the guest
(templates set it); change it later in **Settings › SSH user in the guest**.

*If it fails:*
- *The serial console needs socat or python3 on this machine*: install `socat`.
- *Add a port forward to the guest's port 22 first (Network tab).*
- *Connection refused*: the guest has no SSH server yet, or is still booting.

## The Storage tab

### Disks

Each disk shows `disk0`, its format and bus, `40 GiB virtual · 3.1 GiB used`, its file, and:

- **Grow…**: type the new size in GiB (bigger than now). It works while the VM runs too. Then grow the partition in
  the guest: `sudo growpart /dev/vda 1 && sudo resize2fs /dev/vda1` on Linux (cloud images do it at boot), Disk
  Management on Windows. Disks cannot shrink here.
- **Convert…** (VM stopped): `qcow2` ↔ `raw`. The new file is made next to the old one, which is kept: delete it
  yourself when the VM works.
- **Detach** (VM stopped): removes the disk from the VM; the file stays.

Above the list: **New disk** (VM stopped: a new `qcow2` VirtIO disk, size in GiB) and **Attach a disk file…** (VM
stopped: a `.qcow2`, `.img` or `.raw` file).

### CD / DVD

The line shows the ISO in the drive, or `empty`. **Insert ISO…** picks an ISO, **Eject** empties the drive. On a
running VM the change is live (*ISO inserted*, *Ejected*).

### Snapshots

A snapshot keeps the state of the disks (and of the RAM when the VM runs) so you can go back to it. Snapshots need a
`qcow2` disk.

1. Click **Take snapshot** and keep or change the name (no spaces), e.g. `snap-2026-11-16-10-30`.
   - A **running** VM saves its RAM too. It pauses while the snapshot is written, and every disk must be `qcow2`.
   - A **stopped** VM saves the disks only.
   *You should see:* the snapshot in the list, with its date, its size and *with RAM* or *disks only*.
2. To go back:
   - **Revert**: the VM goes back to the snapshot (it asks first: what changed since is lost). For a stopped VM this
     needs `qemu-img`.
   - **Start from it** (a stopped VM and a snapshot *with RAM*): starts the VM exactly in the state of the snapshot,
     programs still open.
3. The trash button deletes a snapshot. The refresh button reads the list again.

*If it fails:* *Snapshots need a qcow2 disk.*: convert the disk (Disks › **Convert…**). *A snapshot name has no
spaces.*

### USB devices

Give a USB device of the host (a stick, a phone, a dongle) to a running VM:

1. Start the VM and open **Storage**. The **USB devices** list shows the devices of the host (hubs are not listed);
   the refresh button lists them again.
2. Click **Give to the VM** next to the device.
   *You should see:* *… given to the VM*. The device leaves the host until you click **Detach** or the VM stops.

*If it fails:* QEMU runs as you and must be able to read and write the device. When it cannot, the dialog **USB
access** shows a udev rule for that device, like:

```bash
echo 'SUBSYSTEM=="usb", ATTR{idVendor}=="046d", ATTR{idProduct}=="c52b", MODE="0660", TAG+="uaccess"' | sudo tee /etc/udev/rules.d/50-neximus-vm.rules
sudo udevadm control --reload-rules
```

Run the two commands it shows (with the IDs of your device), unplug the device, plug it in again, and click **Give to
the VM** again.

## The Network tab

The first line says how the VM is connected (NAT, bridge, or none).

### Port forwards (NAT)

A port forward makes a port of the guest reachable on the host, on `127.0.0.1`.

1. Click **Add** next to **Port forwards**.
2. Type `host port:guest port`, for example:
   - `8080:80`: the guest's web server at `http://127.0.0.1:8080` on the host;
   - `udp 5353:53`: a UDP port;
   - `0.0.0.0:8080:80`: open to your network, not only to this machine.
3. Click OK.
   *You should see:* `tcp 127.0.0.1:8080 → guest 80` in the list. On a running VM it works at once (*Forward added
   (live)*).

The trash button removes a forward (live too). A forward to guest port `22` is marked `SSH`, and **SSH into the VM**
uses it. For a VM on a server, the port opens on the server's `127.0.0.1`.

*If it fails:* *Port forwards are for NAT (user-mode) networking.* *Host port … is forwarded twice.* *Write it as
host:guest, e.g. 8080:80*.

### Shared folders

Share a folder of the host with the guest:

1. Click **Share a folder…** and pick the folder (on a server, type its path).
   *You should see:* the folder, `→ /mnt/project (tag project)`, and the note *Shared over virtiofs* (or 9p).
2. Restart the VM: shares apply at the next start.
3. Click **Mount command**: it copies the command; run it in the guest. With virtiofs:

```bash
sudo mkdir -p /mnt/project && sudo mount -t virtiofs project /mnt/project
```

With 9p (when virtiofsd is missing):

```bash
sudo mkdir -p /mnt/project && sudo mount -t 9p -o trans=virtio,version=9p2000.L,msize=262144 project /mnt/project
```

To mount it at every boot, add a line to the guest's `/etc/fstab`:

```bash
project /mnt/project virtiofs defaults,nofail 0 0
```

**Make read-only** / **Make writable** switches the guest's access; **Remove** stops sharing (both at the next
start). The mount tag comes from the folder name (1 to 31 letters, digits, `_` or `-`).

*If it fails:* *Shared folders need virtiofsd or a QEMU built with 9p (virtio-9p-pci).*: install
[virtiofsd](action:help.open:dep:virtiofsd).

### Agents in this VM (sandbox)

Run an agent's CLI inside the VM instead of on your machine. Its project folder is shared into the VM and the CLI
runs there over SSH, in that folder.

Before: the VM runs with a port forward to guest port `22`, its SSH user is set (templates set it), the user can use
`sudo` (to mount the folder), and the agent's CLI (e.g. Claude Code) is installed in the guest.

1. Under **Agents in this VM (sandbox)**, each agent of the Workspace shows its folder and *shared → …* or *not
   shared*. (No agent yet? Make one in the [Workspace](action:nav.agents).)
2. Click **Share its folder**, then restart the VM.
3. Click **Run in the VM**.
   *You should see:* the **Console** tab, an SSH session in the guest, in the agent's folder, running its CLI. The
   folder is mounted first when it is not.

*If it fails:* the toast says what is missing: *… is not shared with …: add it in Network › Shared folders (then
restart the VM).*, *… has no port forward to its SSH port (22).*, *Set the SSH user of … (Settings tab).*

## The Settings tab

**Name**, **vCPUs**, **Memory (MiB)**, **OS**, **Firmware** (**BIOS** / **UEFI**), **Secure Boot**, **TPM 2.0**,
**Machine** (**q35 (modern)** or **pc (i440fx, old guests)**), **Network** (**NAT** / **Bridge** / **None**),
**Bridge**, **Network card** (**Auto**, **virtio**, **e1000e**), **Display**, **SSH user in the guest**, **Start with
Neximus**, **More QEMU arguments** (e.g. `-device intel-hda -device hda-duplex` for sound) and **Notes**. Click
**Save**.

The settings apply at the next start of the VM. Saving checks that the host has the UEFI firmware and swtpm when you
ask for them.

## libvirt VMs

When libvirt is installed, its VMs (`qemu:///system`, the ones of virt-manager) are in the same list, with a
**libvirt** badge on the card and **libvirt** in the header. Type `libvirt` in the search box to see only them.

- **Start**, **Shut down**, **Pause**, **Resume**, **Reset**, **Force stop** (`virsh destroy`), **Reboot**, and
  **Autostart: on** / **Autostart: off** (start with the host).
- **Display** shows their VNC screen. A VM with only a SPICE display is not shown: add a VNC graphics device in
  virt-manager, or use virt-viewer.
- **Snapshots** are libvirt's (*current* marks the current one).
- **Delete** undefines the VM (`virsh undefine`); untick **Keep the disk images** to remove its storage volumes too.
- The hardware, disks, network and USB of a libvirt VM are set in libvirt: virt-manager, or `virsh edit NAME`. The
  serial console: `virsh console NAME` in a terminal.

*If it fails:* the missing-tools list shows *libvirt: …*. Usually: the service is not running, or you are not in the
`libvirt` group (Step 4, then log out and in).

## Where the files are

| What | On this machine | On a server |
|---|---|---|
| A VM (disks, UEFI variables, TPM state, logs) | `~/.local/share/neximus/vms/<id>/` | `~/.local/share/neximus-vms/<id>/` |
| Downloaded cloud images | `~/.local/share/neximus/vms/images/` | `~/.local/share/neximus-vms/images/` |

The dialogs show the exact folder (*Its files go to …*). `qemu.log` and `serial.log` of a VM are in its folder.

## Troubleshooting

| Problem | What to do |
|---|---|
| The VM is very slow | KVM is not used: the top bar has no `KVM`. Check Step 1 and Step 3 |
| *QEMU is not installed* | Install [QEMU](action:help.open:dep:qemu) on that host, then click the refresh button |
| *NAME did not start: …* | Read the error; on this machine, see *Last lines of the QEMU log* in **Overview** |
| *… is already running.* | The VM runs already (maybe started before Neximus was restarted): click the refresh button |
| A host port is already in use | Another program or VM uses it: change the forward in **Network** |
| Black screen, *Connecting to the display…* | Wait for the boot, or click **Disconnect** and **Connect** in **Display** |
| Keys go to your desktop instead of the guest | Click the screen first. For Ctrl+Alt+Del use the button |
| The serial console stays empty | Press `Enter`. The guest may not use `ttyS0` (see the Console tab) |
| SSH: *Connection refused* | The guest is booting, or has no SSH server. Check the port forward to `22` |
| *Connect to SERVER first.* | Pick the server and click **Connect** |
| Windows 11: *This PC can't run Windows 11* | Use the **Windows 11** preset: UEFI, Secure Boot, TPM 2.0, 8 GiB, 80 GiB |
| Bridge: the VM does not start | The bridge must exist on the host and be allowed in `/etc/qemu/bridge.conf` |
| USB: *QEMU cannot open …* | Add the udev rule from the **USB access** dialog |
| libvirt VMs are missing | Step 4, and the `libvirt` group |

More in [Troubleshooting](action:help.open:tutorial:troubleshooting).

## See also

- [SSH and SSH Keys](action:help.open:tutorial:ssh)
- [Remote Access](action:help.open:tutorial:remote-access)
- [Troubleshooting](action:help.open:tutorial:troubleshooting)
