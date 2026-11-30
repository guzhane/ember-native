# Moving ember's system onto the eMMC

Status 2026-11-29: **prepared, not performed.** Nothing has been written to the eMMC. The tools below
were run only as a dry run on the Pi and against a loop-device image on the laptop.

The plan: the Armbian system that runs from the dev SD card today (with ember, the lean Mesa, the
service and the boot trim) is copied onto the Orange Pi 3 LTS's 8 GB eMMC, replacing LibreELEC. The
SD card stays as it is: dev system and rescue card.

| File | Purpose |
|---|---|
| `tools/pi/build-uboot.sh` | rebuilds Armbian's U-Boot byte for byte, plus a `bootdelay=0` variant |
| `tools/pi/install-emmc.sh` | the installer: runs on the Pi booted from the SD, dry run by default |
| `~/Backups/opi3-libreelec-emmc-2026-11-29/` (laptop) | verified raw backup of the eMMC (LibreELEC), see `RESTORE.txt` |

## 1. U-Boot

### What Armbian ships

`linux-u-boot-orangepi3-lts-current` 26.11.3:
- `/usr/lib/linux-u-boot-current-orangepi3-lts/u-boot-sunxi-with-spl.bin`, 839,301 bytes, sha256
  `f264448f…1d69f13`.
- U-Boot v2026.10 (commit `5508406`) plus Armbian's `v2026.10-sunxi64` patches (21 files: the
  family dir plus `board_orangepi3-lts`), from armbian/build at `0bf4c8e` (the
  `BUILD_REPOSITORY_COMMIT` in `/etc/armbian-release`).
- The board's `orangepi_3_lts_defconfig`.
- TF-A `lts-v2.14.11` (`DEBUG=1`) as BL31, and crust as SCP firmware.
- Built with trixie's `aarch64-linux-gnu-gcc 14.2.0-19`; the binary carries the compiler string.

Layout of the file:
- 0 – 32 KiB: the eGON SPL (DRAM init).
- From 32 KiB: a FIT with `uboot`, `atf`, `scp` and `fdt-1`. The FIT has no hashes or signatures;
  the SPL loads it from the boot device at SPL offset + 32 KiB.

Relevant defaults:
- `CONFIG_BOOTDELAY=1`.
- `preboot=usb start`. `ARCH_SUNXI` selects `USE_PREBOOT`, and `PREBOOT` defaults to `usb start`
  when `USB_KEYBOARD` is set.
- `boot_targets=fel mmc_auto usb0 pxe dhcp`. `mmc_auto` boots from the mmc device U-Boot itself was
  loaded from, then the other one.
- The environment is `ENV_IS_IN_FAT`, but there is no FAT partition, so nothing can be saved.

### The rebuild (`tools/pi/build-uboot.sh`)

It runs in a Debian trixie container (`ember-uboot-xbuild:trixie`): about 8 minutes the first time,
then about 40 s. It fetches the stock binary and its full `.config` from the Pi (both pinned by
sha256), or takes them from `--stock DIR`. BL31 and SCP are **extracted from the stock FIT**, not
rebuilt, so they are identical by construction. Only the SPL and U-Boot proper are compiled.

Two builds come out:

| Output (`build/pi/u-boot/`) | Config | sha256 |
|---|---|---|
| `u-boot-sunxi-with-spl-stock.bin` | Armbian's, as shipped | `f264448fe78d0e92efa25e91d85b94a2068c092c65588ba15b46108a11d69f13` |
| `u-boot-sunxi-with-spl-control.bin` | Armbian's `.config`, unchanged | `32540121cf5ad361663384fcc781b7cbad2beca099450e3a893495797f7b97fb` |
| `u-boot-sunxi-with-spl-bootdelay0.bin` | `+ CONFIG_BOOTDELAY=0`, `CONFIG_PREBOOT=""` | `20cc9b94d1d7a7bf21b4450aeb85d0ec4198a33d557e78106e87f0970a946c9f` |

`compare.txt` checks each component against the stock binary:

```
control with the stock FIT timestamp: sha256 f264448f…1d69f13 -> IDENTICAL to stock
== control vs stock
  spl (eGON)       identical (32768 bytes)
  fit timestamp    DIFFERS: 1 byte   (binman stamps SOURCE_DATE_EPOCH 14:12:01; Armbian's FIT says 14:12:09)
  fit uboot        identical (703696 bytes)
  fit atf          identical (49268 bytes)
  fit scp          identical (12652 bytes)
  fit fdt-1        identical (38816 bytes)
== bootdelay0 vs stock
  spl, atf, scp, fdt-1 identical; only the uboot payload differs (13086 bytes)
  default env: bootdelay=0, no preboot variable
```

So the recipe reproduces Armbian's binary exactly. With the FIT timestamp field put back, the
control's sha256 is the stock one. The `bootdelay0` binary differs from stock only in U-Boot proper,
and only by the two config options. It is reproducible: two runs gave the same sha256.

What it took to get an exact match:
- Patches applied in Armbian's order: unique file names from both dirs, sorted with `LC_ALL=C`.
- No `.git` in the tree. Otherwise `setlocalversion` appends `-dirty` or `+` to the version string,
  which shifts everything after it.
- `SOURCE_DATE_EPOCH` set to the stock banner time.

The two changes, and why they are safe:
- **`CONFIG_BOOTDELAY=0`** saves the 1 s countdown. With 0, U-Boot still polls the serial console
  once, so holding a key at power-on still stops autoboot (`-2` would not). **LibreELEC's U-Boot
  (2025.07) on this same eMMC already runs `bootdelay=0`** (read from the backup), so this board has
  been booting with no countdown all along.
- **`CONFIG_PREBOOT=""`** drops the `usb start` that runs before anything else on every boot. It
  brings up xHCI, EHCI and OHCI and enumerates the bus, including the 2.4 GHz remote's dongle.
  - Nothing on the normal path needs USB. The `usb0` boot target still runs `usb start` itself if
    mmc fails (checked in the built binary: `usb_boot=usb start; if usb dev …`), so USB boot stays
    available as a rescue.
  - The cost of `usb start` was not measured (no serial log); it is probably a few hundred ms to
    over a second.
- Not changed: `boot_targets`, the network (Ethernet is only probed at "Net:", without DHCP; pxe
  and dhcp are reached only after mmc fails), drivers, the SPL.

The `bootdelay0` binary has **never booted**: nothing was flashed. That is why the installer
defaults to the stock U-Boot and takes the fast one only with `--uboot bootdelay0`. If it fails, the
SD card still boots (see Rollback), and the stock binary can be written back the same way.

### Where U-Boot goes

The H6 boot ROM tries the SD card (SMHC0) first, then the eMMC (SMHC2), and reads the eGON image at
**8 KiB (sector 16)**. What is shown for this board, rather than recalled from documentation:
- LibreELEC boots it from the eMMC with its SPL at 8 KiB of the **user area**.
- EXT_CSD `PARTITION_CONFIG` = `0x00` (read with `mmc extcsd read`, read-only): no hardware boot
  partition is enabled.
- In the backup, `mmcblk2boot0.img` and `mmcblk2boot1.img` are all zeros.

The installer keeps exactly that state. It refuses if `PARTITION_CONFIG` ever enables a boot
partition, and it never writes boot0/1 or EXT_CSD.

So, on SD and eMMC alike:

```sh
dd if=u-boot-sunxi-with-spl.bin of=/dev/<whole disk> bs=1k seek=8 conv=fsync,notrunc
```

This is exactly Armbian's `write_uboot_platform`. `install-emmc.sh` does it as its last step and
reads the bytes back with O_DIRECT. Don't use a GPT on these disks: its partition entry array
(sectors 2–33) overlaps the SPL at sector 16. Use a dos label.

Correction to docs/pi-boot.md: an Armbian `linux-u-boot-*` package upgrade does **not** rewrite the
disk. Its postinst writes U-Boot only with `FORCE_UBOOT_UPDATE=yes`. It does replace the file in
`/usr/lib/linux-u-boot-*`, and `armbian-config`'s "install/update bootloader" would write that file.
So a `bootdelay0` U-Boot on the eMMC survives upgrades unless someone runs that.

## 2. The installer (`tools/pi/install-emmc.sh`)

Run it on the Pi, booted from the SD, as root. Without flags it is a dry run: it checks everything
and prints every command it would run, with the real values (new UUID, label-id, U-Boot sha256).
It writes only with **both** `--i-have-a-backup` and `--yes`. Given only one of them, it refuses.

### Why not `armbian-install`?

On this image `armbian-install` is a shim for `armbian-config --api module_partitioner`
(armbian/configng, a trunk build that changes often). For "boot from eMMC, system on eMMC" its
install engine does:
- a dos table (because the SPL is at sector 16);
- one ext4 root partition starting at 16 MiB (`FIRSTSECTOR=32768`; `BOOTLOADER_RESERVED_MIB=4` for
  this board, raised to the 16 MiB floor), with `/boot` as a directory;
- `rsync -ax --delete --exclude-from=/usr/lib/armbian-install/exclude.txt`, then `/boot`;
- `rootdev=UUID=` in `armbianEnv.txt` and a fresh fstab;
- `write_uboot_platform` (`dd … bs=1024 seek=8`).

`install-emmc.sh` produces **the same layout**, but in a script we own and have tested:
- **rsync `-aHAX`.** Armbian's `-ax` drops hard links, ACLs and xattrs, and file capabilities are
  xattrs (`ping`'s `cap_net_raw`).
- **The copy comes from a plain bind mount of `/`.** That is the on-disk `/var/log` under log2ram's
  zram, nothing from other mounts.
- **mkfs uses the SD root's exact ext4 feature list.** U-Boot reads that set today; trixie's
  default `mkfs.ext4` adds `orphan_file` (checked).
- **It rewrites the SD's UUID/PARTUUID wherever they are written down.** That includes
  boot-trim's `armbianEnv.txt.ember-orig` and its backup. A later `boot-trim.sh undo --boot` on the
  eMMC would otherwise point root at the SD.
- **It verifies everything before writing U-Boot, and writes U-Boot last.** An eMMC without U-Boot
  doesn't boot, so a half-done install can't half-boot.
- **The ember-specific checks:** ember-app must not be running (its SQLite db), the eMMC is found
  by its `boot0` partition and MMC type, the EXT_CSD boot config is checked, and the target is
  locked against udev.

### Flags

```
sudo ./install-emmc.sh [--target DEV] [--uboot stock|bootdelay0|FILE] [--enable-ember] [--fresh]
                       [--i-have-a-backup --yes]
```

- `--target`: by default, the only mmc disk with a `<dev>boot0` (`/dev/disk/by-path/*-boot0`) that
  is not the disk `/` lives on. An explicit target must pass the same checks. No device names are
  hard-coded.
- `--uboot`:
  - `stock` (default): `/usr/lib/linux-u-boot-*/u-boot-sunxi-with-spl.bin`;
  - `bootdelay0`: the `u-boot-sunxi-with-spl-bootdelay0.bin` next to the script;
  - or a file.

  The binary is identified by sha256 in the plan.
- `--enable-ember`: `systemctl --root=<copy> enable ember.service ember-side.timer`, on the eMMC
  only. Today the SD has ember disabled (the reboot test in docs/pi-boot.md is still pending).
- **Idempotent.** A second run that finds its own layout (one partition at 16 MiB, ext4 labelled
  `armbi_emmc`) keeps it: same UUID, `rsync --delete`, fix-ups again, U-Boot rewritten only if it
  differs. `--fresh` repartitions.
  - Note: re-running from the SD makes the eMMC equal to the SD again. Once the eMMC is the live
    system, that would revert its `ember.db` and config.

### Source preflight (dry run too, before anything is written)

What the copy needs must already be right on the SD, because the copy is otherwise only checked
after the eMMC has been erased. Checked:
- the boot files;
- fstab mounts `/` by the SD's UUID, and `armbianEnv.txt`'s `rootdev` is that UUID or PARTUUID, so
  the fix-ups will apply;
- `config.toml` is 0600;
- `/opt/ember/bin/ember-app` (required with `--enable-ember`);
- every file `install-service.sh` installs, plus `asound.conf`, compared with `tools/pi`;
- boot-trim's masks.

Missing or wrong boot, id or config items are `FAIL`: the real run refuses before touching the
eMMC. Drift from `tools/pi` is a `WARN`: other workers keep editing `ember.service`, and the copy
carries whatever the SD has installed. To carry the `tools/pi` versions, run
`sudo ./install-service.sh` on the SD first (it is idempotent and enables nothing), or after the
first eMMC boot. On the Pi today every item is `ok`.

### Refusals (checked before anything is written)

- not root;
- `/` not on an SD card (`device/type` = `SD`, no boot partitions);
- the target is not an eMMC (`device/type` = `MMC` plus `<dev>boot0`), or is the root disk;
- EXT_CSD enables a boot partition;
- ember-app is running (act mode; the dry run only warns). It is checked again after the copy;
  if it started meanwhile, the script stops before U-Boot;
- the source (+10 %) doesn't fit;
- a target partition is mounted read-write. LibreELEC's read-only `/mnt/le-ro` is unmounted, in act
  mode only.

The script never touches `<dev>boot0`/`boot1` or EXT_CSD.

### Act mode, in order

1. Unmount `/mnt/le-ro`, `blockdev --setrw` on the eMMC and its partitions, then take an exclusive
   `flock` on the disk. That is systemd's convention for partitioners: udev holds back its probing
   until the lock goes.
2. Fresh layout:
   - `wipefs` the old partitions and the disk, zero the first 16 MiB;
   - `sfdisk`: dos table, new random label-id, `start=32768, type=83, bootable`;
   - load the new table into the kernel: `BLKRRPART`, or if that is refused, `partx -d` then
     `partx -a`. Before mkfs, `/sys/class/block/<p1>/start` must be 32768. A stale LibreELEC p1
     node (start 8192) is never formatted: the script stops;
   - `mkfs.ext4 -L armbi_emmc -U <uuid> -b 4096 -I 256 -m 1 -O none,<SD's features>`.
3. Mount the eMMC partition (and refuse if it isn't a mountpoint, so the copy can't fill the SD).
   Make a read-only bind mount of `/`, then
   `rsync -aHAXx --numeric-ids --delete --delete-excluded`. Exit 24 (files vanished on the live
   system) is accepted, as in Armbian's engine.
   - Excluded: the contents of `/dev /proc /sys /run /tmp /mnt /media /var/tmp /var/log/journal
     /var/log.hdd`, plus cached `.deb`s.
   - Home directories are copied whole, including the other workers' dev directories (~700 MB).
     The system uses 3.4 GB of the 7.3 GB.
4. Fix-ups on the copy:
   - every text file under `/etc`, `/boot` and `/var/lib/ember-boot-trim` that names the SD's root
     UUID or PARTUUID gets the eMMC's. On the Pi today: `/etc/fstab`, `/boot/armbianEnv.txt` and
     `/etc/fstab.armbian-tuning.20261125-202515`;
   - the marker `/etc/ember-emmc-install` (date, source ids, U-Boot sha256);
   - optionally, ember enabled.
5. Verify:
   - boot files: `boot.scr`, `armbianEnv.txt`, `Image`, `uInitrd`, the dtb;
   - the filesystem UUID, the fstab `/` line, `rootdev`, the PARTUUID, and the partition at
     32768/83/bootable;
   - no SD ids left;
   - mode and owner equal to the source for `/opt/ember` (binary, Mesa env), `~ember`,
     `~/.config/ember` (700), `config.toml` (600), `~/.local/share/ember` (db, picons),
     `/etc/asound.conf`, sudoers (440) and boot-trim's state;
   - every file `install-service.sh` installs, identical between the SD and the copy;
   - boot-trim's masks carried over.

   On any failure the script stops **before** U-Boot is written.
6. Unmount, then `e2fsck -fn`.
7. `dd` U-Boot to 8 KiB, read it back with O_DIRECT and `cmp`.

`install-service.sh` and `boot-trim.sh` are **not run in a chroot**. Their `udevadm control`,
`systemctl show` and `findmnt /` don't work right there. Instead:
- The SD has both applied, so the copy carries them: the unit files, udev rule, sudoers, the side
  slice and timer, the masks and disables, the modules-load and system.conf files, and
  `/var/lib/ember-boot-trim`.
- The preflight compares them with `tools/pi`, and step 5 checks the copy against the SD.
- After the first eMMC boot, run both natively: `install-service.sh --status` and
  `boot-trim.sh status`, and `install-service.sh` again if a file differs. Then, after one good boot,
  `boot-trim.sh apply --boot --no-initrd`, which picks up the eMMC's PARTUUID from `findmnt /`.

### How it was tested

**On the Pi:** dry run only. The script and the `bootdelay0` binary are in `~/emmc-prep/tools/`, and
the last plan is in `~/emmc-prep/dry-run.txt`.
- It found `/dev/mmcblk2` (the only disk with a boot0) and read `PARTITION_CONFIG=0x00`.
- Source preflight: all `ok` (no drift from `tools/pi`).
- It planned the commands above.
- `/sys/block/mmcblk2{,boot0,boot1}/stat` showed **0 writes** before and after, `ro` was still 1,
  and `/mnt/le-ro` was still mounted read-only.
- `--yes` without `--i-have-a-backup` was refused.
- The live copy path, without the eMMC: a read-only bind of `/` under `~/emmc-prep`, then
  `rsync -n` with the script's flags and excludes into an empty directory. That writes nothing,
  and the bind was unmounted afterwards.
  - rsync exited 0: 62,245 files, 3.2 GB.
  - The bind shows the on-disk `/var/log` (4.5 MB) under log2ram's zram, and an empty
    `/var/log.hdd`.

**On the laptop:** the real write path against a loop device, in a privileged trixie container.
- A 7,818,182,656-byte sparse image (the eMMC's exact size).
- The source was a staged tree from the Pi: the real `/boot`, fstab, `/etc/systemd/system`, udev
  rule, sudoers, asound.conf, `/opt/ember`, the stock U-Boot and boot-trim state.
  - Dummy `config.toml` (0600) and `ember.db`; no secrets left the Pi.
  - Added on purpose: a hard-link pair, a user xattr and a file capability.
  - The boot stage simulated as applied: `rootdev=PARTUUID=d17af890-01`, with the `.ember-orig`
    copies.
- The image started with **LibreELEC's partition table** (p1 FAT at 8192, p2 to the end), with
  `loop0p1`/`loop0p2` nodes present. So the fresh run had to replace a live, different table, just
  as on the eMMC.
- `--test-loop` admits only major-7 devices. Loops don't do `BLKRRPART`, so this exercised the
  `partx -d`/`partx -a` fallback and the sysfs start check on real `loop0p1` nodes, the same code
  path as `mmcblk2p1`. The offset-loop fallback for containers without partition nodes was not
  needed.
- Results:
  - **Negative cases:** only `--yes`; `--test-loop` without `--source`; a non-loop disk under
    `--test-loop` (`/dev/nvme0n1` → refused); a loop device without `--test-loop` (refused: not the
    SD system). All exit 1.
  - **The dry run left the image unchanged** (sparse-aware sha256 equal before and after).
  - **Fresh install** with `--uboot bootdelay0 --enable-ember`: 57 checks ok (21 preflight + 36
    verify), 0 warnings, 0 failed. Then, by inspection:
    - `sfdisk -d` shows a dos table, `start=32768, size=15237120, type=83, bootable`; the kernel
      has only `loop0p1`, starting at 32768 (the old p2 node is gone);
    - MBR signature 55aa, disk id = the label-id;
    - `e2fsck -fn` is clean, and the ext4 features equal the SD's (minus `needs_recovery`);
    - the bytes at 8 KiB equal the U-Boot file, and the **eGON checksum verifies** (0xd06ca587);
    - the FIT magic sits at 40 KiB, and 1–16 MiB is otherwise zero;
    - fstab has `UUID=<new>`, `armbianEnv.txt` has `rootdev=PARTUUID=<label-id>-01`, and
      `.ember-orig` plus boot-trim's backup have `UUID=<new>`;
    - modes and owners are preserved (`config.toml` 600 1000:1000, sudoers 440);
    - the hard link is still one inode with 2 links, `ping` keeps `cap_net_raw=ep`, and the xattr
      is kept;
    - journal, `/tmp` and `/mnt` contents were excluded, `/var/log` was kept, and `lost+found` is
      there;
    - ember is enabled and `keyboard-setup` is masked (`/dev/null`).
  - **Second run:** update mode. Same partition table, same UUID, rsync sent 22 KB of 138 MB,
    U-Boot "already identical", 57 ok.
  - **`--fresh` with the stock U-Boot:** it identified the stock binary by sha256 and the
    read-back was identical.
  - The host kernel log shows exactly four ext4 mounts per test run, all the script's and the
    harness's. Nothing auto-mounted.
- Found and fixed along the way:
  - the exclude globs were expanded by the shell;
  - an Armbian fstab backup also names the SD UUID;
  - the host's `udiskie --automount` grabbed the freshly made ext4. The `flock` above fixed that;
    the earlier run's loops were detached and the image deleted;
  - `partx -u` as the re-read fallback left LibreELEC's old p2 node and dropped p1, because the
    new p1 overlaps the old p2. It is now `partx -d` then `partx -a`, plus the start check;
  - checks that only depend on the SD now run in the preflight, before the wipe.

Not tested, because it can't be without a real write:
- the eMMC actually booting this layout (Armbian's standard eMMC layout, but not seen on this board
  yet);
- the `bootdelay0` binary;
- `BLKRRPART` on `mmcblk2` itself (it works on mmc disks with nothing mounted; if refused, the
  tested `partx` fallback runs);
- the copy speed (estimated: SD read 23.8 MB/s → 3.4 GB in about 3–6 min).

## 3. Procedure (on the day)

What the owner needs to do or decide:

1. **Decide** the U-Boot (`stock`, or `bootdelay0`, which has never booted), and whether ember
   should start at the first eMMC boot (`--enable-ember`). Recommended: `--enable-ember` only after
   the SD reboot test in docs/pi-boot.md has passed.
2. **Laptop:** if using `bootdelay0`, run `tools/pi/build-uboot.sh` and check
   `build/pi/u-boot/SHA256SUMS`. Then push the tools:
   ```sh
   tar -C tools/pi -cf - install-emmc.sh install-service.sh boot-trim.sh ember.service asound.conf systemd \
       -C ../../build/pi/u-boot u-boot-sunxi-with-spl-bootdelay0.bin |
     ssh -i ~/.ssh/id_ember_dev -o IdentitiesOnly=yes -o UserKnownHostsFile=~/.ssh/known_hosts_ember_dev \
       ember@192.168.1.140 'mkdir -p ~/emmc-prep/tools && tar -C ~/emmc-prep/tools -xf -'
   ```
3. **Pi:** stop every ember-app instance (`sudo systemctl stop ember`, `tools/pi/deploy-app.sh stop`,
   other workers' runs, by PID) and anything else writing to `~/.local/share/ember`.
4. **Dry run** and read the plan:
   `cd ~/emmc-prep && sudo ./tools/install-emmc.sh --uboot bootdelay0 --enable-ember`.
5. **Real run:** the same command plus `--i-have-a-backup --yes`. It takes about 5–10 min. Every
   preflight and verify line must say `ok` (`WARN` only for drift from `tools/pi`), and the
   bootloader step must print `U-Boot read back (O_DIRECT): identical to …`.
6. `sudo poweroff`, wait for the LED, **remove the SD card** (the boot ROM always prefers it),
   then power on. The owner needs to be at the Pi for this step.
7. **After it comes up.** ssh is the same: host keys and machine-id were copied, so it gets the
   same DHCP lease, `192.168.1.140`.
   ```sh
   findmnt /                                    # /dev/mmcblk?p1 (the eMMC), UUID from the install output
   cat /etc/ember-emmc-install
   sudo ~/pi-boot/tools/install-service.sh --status
   sudo ~/pi-boot/tools/boot-trim.sh status
   systemd-analyze; systemctl --failed
   sudo dd if=/boot/Image of=/dev/null bs=4M iflag=direct   # eMMC read speed (HS200, est. ≥ 4× the SD)
   ```
   Then run the reboot-test checks in docs/pi-boot.md. After one good boot,
   `sudo ~/pi-boot/tools/boot-trim.sh apply --boot --no-initrd`.
8. Keep the SD card labelled and safe: it is the rescue system.

## 4. Rollback

The ladder, from cheap to full:

- **The eMMC doesn't boot, or boots badly:** power off, insert the Armbian SD, power on. The boot
  ROM tries SD first, and the SD's U-Boot (`mmc_auto`) boots from the SD.
  - The eMMC got new UUIDs, so the two systems never claim the same root.
  - From there: re-run the installer, write the stock U-Boot back
    (`dd if=/usr/lib/linux-u-boot-current-orangepi3-lts/u-boot-sunxi-with-spl.bin of=/dev/<emmc> bs=1k seek=8 conv=fsync,notrunc`),
    or restore LibreELEC.
- **Back to LibreELEC (full restore),** from the SD system. The image covers the whole user area,
  including LibreELEC's U-Boot at 8 KiB. boot0/1 were zeros and stay untouched:
  ```sh
  # on the Pi: find the eMMC by path, not by name
  E=$(readlink -f /dev/disk/by-path/platform-4022000.mmc); echo $E; lsblk $E
  sudo umount ${E}p* 2>/dev/null; sudo blockdev --setrw $E
  # on the laptop (~/Backups/opi3-libreelec-emmc-2026-11-29/, see RESTORE.txt)
  zstd -dc mmcblk2.img.zst | ssh … "sudo dd of=$E bs=4M conv=fsync status=progress"
  ssh … "sudo head -c 7818182656 $E | sha256sum"   # must equal mmcblk2.img.sha256.local
  ```
  Then power off, remove the SD, and LibreELEC boots as before. The image holds LibreELEC's
  credentials: it stays 0600 and is never printed.

## 5. Open question: LibreELEC as a fallback on an SD card

The idea: keep a card with LibreELEC to insert when ember is broken and the TV must work tonight.
The question is whether the eMMC image boots from an SD card. Read-only analysis of the backup (no
flashing):

- **Partition table** (`partition-table.sfdisk`): dos, label-id `0x2add7b40`.
  - p1 FAT32 `LIBREELEC`: sector 8192 (4 MiB), 512 MiB, bootable.
  - p2 ext4 `STORAGE`: sector 1056768 up to the last byte of the 7,818,182,656-byte eMMC.

  A dos table with nothing in the first 4 MiB but the bootloader: a plain sunxi SD layout.
- **Bootloader:** an eGON SPL at 8 KiB ("U-Boot SPL 2025.07"), its FIT at 40 KiB, zeros otherwise.
  This is exactly where the boot ROM looks on an SD card. The image's boot0/boot1 are empty, so
  nothing eMMC-specific is involved.
- **LibreELEC's U-Boot environment:** `boot_targets=fel mmc_auto usb0 pxe dhcp`.
  `bootcmd_mmc_auto` runs mmc0 first when it was loaded from mmc0 (the SD), so it boots from the
  card it came from. It also has `bootdelay=0`.
- **Kernel/root lookup:** `extlinux/extlinux.conf` on p1 says
  `APPEND boot=UUID=0111-4742 disk=UUID=89e3716d-…`. Partitions are found by UUID, not by
  `/dev/mmcblkN`, so the device it lands on doesn't matter.

**Verdict:** very likely bootable from an SD card as-is. Unproven, since nothing was flashed.
Caveats:
- **Card size:** the image is 7,818,182,656 bytes and p2 runs to its very end. The card must be at
  least that big. Many "8 GB" cards are smaller (7.4–7.9 GB). Use a 16 GB card; the extra space
  stays unused.
- **A second card.** The Armbian SD is the dev system and the eMMC rescue card, so it can't also be
  the LibreELEC card.
- **Never have LibreELEC on the eMMC and on an SD at the same time** (for example after a full
  rollback). Both would carry the same UUIDs, and LibreELEC would mount whichever it finds first.
- The card holds LibreELEC's credentials (Jellyfin and the rest are on `STORAGE`). Treat it like
  the backup.
- Writing it (laptop, `sudo`, double-check the device):
  `zstd -dc mmcblk2.img.zst | sudo dd of=/dev/sdX bs=4M conv=fsync status=progress`.
  `tools/pi/flash-sd.sh`'s device checks are the model to follow; that script itself is for Armbian
  `.img.xz` images.
- The first test of that card is the proof. Insert it with the eMMC holding Armbian, power on, and
  LibreELEC should come up. Remove it and ember comes back.
