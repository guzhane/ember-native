# Pi boot: ember as a systemd service, and a fast boot (SPEC §1, §7 Phase 3)

Status as of 2026-11-29, dev Pi (Armbian 26.11.3 trixie, kernel 6.18.65, root on the SD card).
Nothing here has been rebooted yet. The service is installed but **disabled**. The services
stage of the trim is **applied** and takes effect at the next boot. The boot stage is
**prepared, not applied**. The reboot test at the end is still to run.

Files:

| File | Installed as | Purpose |
|---|---|---|
| `tools/pi/ember.service` | `/etc/systemd/system/ember.service` | the app on the console |
| `tools/pi/systemd/ember-splash.service` | `/etc/systemd/system/` | boot splash until the app's first frame (pulled in by ember.service) |
| `tools/pi/systemd/71-ember.rules` | `/etc/udev/rules.d/` | `/dev/ember/{gpu,cec}` for systemd; HDMI `status` writable by `video` |
| `tools/pi/systemd/device-timeout.conf` | `dev-ember-{gpu,cec}.device.d/ember.conf` | waits for those nodes last at most 8 s |
| `tools/pi/systemd/ember-power.sudoers` | `/etc/sudoers.d/ember-power` | Settings → Power without blanket sudo |
| `tools/pi/systemd/ember_side.slice`, `ember-side.{target,timer}` | `/etc/systemd/system/` | low-priority home for optional side services |
| `tools/pi/systemd/side-service.conf.example` | per service, by hand | drop-in template for such a service |
| `tools/pi/install-service.sh` | | idempotent installer (`--enable`, `--disable`, `--uninstall`, `--status`, `--push`) |
| `tools/pi/boot-trim.sh` | | `plan` / `apply` / `undo` / `status`; the boot stage only runs with `--boot` |

All paths are device-agnostic. Root is found with `findmnt /`. The boot directory is wherever
`boot.scr` + `armbianEnv.txt` live. Device nodes match by udev subsystem and kernel name.
Nothing names `mmcblk0`, `mmcblk2` or the SD card, so the same scripts replay on an eMMC install.

## The service

```sh
tools/pi/install-service.sh --push --bin build/pi/ember-app            # install/refresh, stays disabled
tools/pi/install-service.sh --push --enable                            # start at next boot
tools/pi/install-service.sh --push --disable                           # back to a login prompt at next boot
ssh … 'sudo ~/pi-boot/tools/install-service.sh --status'
```

What `ember.service` does, and why:

- **Early start.** `DefaultDependencies=no`, ordered only after `local-fs.target`,
  `systemd-remount-fs` (the app writes its db and cache) and `systemd-journald.socket`. A
  normal service waits for `basic.target`. On the measured boot that came 7.0 s into userspace,
  because sysinit waits for zram → log2ram → journald → tmpfiles. Network, DNS, NTP and sound
  are **not** waited for. Ethernet carrier came ~7.7 s into userspace and the first NTP sync
  only after 45 s, so Home has to come up without them.
  - Sync retries a failed full sync ("network not up yet").
  - UI sounds open ALSA on demand and retry 2 s after a failure. The HDMI sound card appeared
    ~4.2 s into userspace.
  - The clock: until `fake-hwclock-load` runs (~4.2 s into userspace) the time is systemd's
    build epoch, then it is the last saved time (at most an hour behind) until NTP syncs.
    Home's clock redraws every minute, so it corrects itself.
  - Art fetches failing before the network is up have not been checked: see the reboot test.
- **Waits for the nodes it needs.** `71-ember.rules` tags the GPU render node and the CEC
  node `TAG+="systemd"` with symlinks `/dev/ember/gpu` and `/dev/ember/cec`. The unit has
  `Wants=`/`After=` on `dev-ember-gpu.device` and `dev-ember-cec.device`. A device unit turns
  active only after udev has set the node's group, so the app never sees a root-only node. A
  missing node holds the start for at most 8 s (drop-in `JobRunningTimeoutSec=8s`, default 90 s).
  - Why CEC matters: `ember-input` opens `/dev/cec0` once at start and has no hotplug for it.
    Evdev remotes are fine, since ember-input retries on inotify `IN_ATTRIB`.
  - Without the rule, render nodes carry only the `uaccess`/`seat` tags, and no
    `dev-dri-*.device` unit exists to wait on.
- **Only thing on tty1.** `Conflicts=getty@tty1.service`. When both are queued at boot,
  systemd keeps the unit that declares the conflict. This was checked on the Pi with two
  throwaway units: the conflicting one ran and the other was dropped. Since the conflict sits in
  ember.service, an installed-but-disabled ember changes nothing; the login prompt only goes
  away once ember is enabled. There is no flag file, because a `Conflicts=` still fires when a
  `ConditionPathExists=` fails, which would leave a dead console. `systemctl stop ember` does
  not bring the getty back; `systemctl start getty@tty1` does. The remotes don't leak keys
  into tty1 because ember-input grabs them (`EVIOCGRAB`).
- **User `ember`** with `SupplementaryGroups=video render input audio`:
  - `video`: `/dev/dri/card*` and `/dev/cec0` (root:video 0660);
  - `render`: `/dev/dri/renderD*`;
  - `input`: `/dev/input/event*`;
  - `audio`: ALSA.

  `install-service.sh` creates the user on a fresh system and adds the groups.
- **libmpv** in `/opt/ember/lib`: the binary carries `RUNPATH /opt/ember/lib` (set in
  `crates/ember-app/build.rs`). On the Pi, `ldd` resolves `libmpv.so.2` to `/opt/ember/lib`.
  `LD_LIBRARY_PATH` is left commented out in the unit.
- **Lean Mesa**: `EnvironmentFile=-/opt/ember/mesa/env` loads the Panfrost-only Mesa without LLVM
  (~48 MB less RSS; docs/pi-mesa.md). It is installed by `install-service.sh --mesa`. Because of the
  `-`, a Pi without `/opt/ember/mesa` runs the app on the system Mesa instead of failing.
- **EDID.** The boot-time EDID read fails behind the soundbar, so the app force-probes as
  DRM master and retries through sysfs (docs/pi-app.md). That sysfs retry only worked as
  root: `status` is `root 0644`. The udev rule makes it group-writable for `video`, so it
  works as `ember`. No `ExecStartPre` reprobe: it would duplicate the app's own probe on
  every start.
- **Restart.** `Restart=always`, `RestartSec=1`, `StartLimitIntervalSec=0`. The app exits
  when no sink is connected (soundbar or projector still off), and the default start limit
  would leave it dead after 5 tries. "Restart Ember" re-`exec`s in place, so systemd sees the
  same PID.
- **Priority.** `Nice=-5`, `CPUWeight=1000`, `IOWeight=1000`, `OOMScoreAdjust=-800`.
- **No sandboxing and no `NoNewPrivileges`.** Settings → Power runs `systemctl reboot`. Polkit
  isn't installed, so it falls back to `sudo -n systemctl reboot|poweroff`.
  `/etc/sudoers.d/ember-power` allows exactly reboot, poweroff and `restart ember.service`.
- **stdin.** `StandardInput=null`, so the debug command FIFO of `deploy-app.sh` is not
  available under the service. Logs go to the journal: `journalctl -u ember`.

Dev workflow with the service enabled: run `sudo systemctl stop ember` before
`tools/pi/deploy-app.sh run`, because only one DRM master can run. Run
`sudo systemctl start ember` afterwards.

### Side services (template)

Optional extras (a sync helper, an exporter, …) must not compete with Home:

1. Put the drop-in `side-service.conf.example` in `/etc/systemd/system/<svc>.service.d/`.
   It sets `Slice=ember_side.slice`, `Nice=10`, `CPUWeight=20`, `IOWeight=20`,
   `IOSchedulingClass=idle`, `MemoryHigh=96M`, `MemoryMax=128M`, `OOMScoreAdjust=500` and
   `After=ember.service`.
2. `ember_side.slice` caps the whole group at `MemoryMax=256M` (cgroup v2: the `cpu`, `io`
   and `memory` controllers are available). The underscore is deliberate: a dash nests a slice
   (`ember-side.slice` would sit under an implicit `ember.slice`, and its weight would compete
   with nothing). Checked: `systemctl show ember_side.slice -p Slice` gives `-.slice`, next to
   `system.slice`.
3. Hang the service off `ember-side.target` instead of `multi-user.target`
   (`systemctl add-wants ember-side.target <svc>`). `ember-side.timer` starts that target
   30 s after boot.

`After=ember.service` alone only means "after the app was exec'd". The timer is what keeps
side services out of the first seconds. If the app sends `sd_notify READY=1` at its first page
flip (proposed below), the unit can become `Type=notify` and the timer can go.

## Boot analysis (the only boot in the journal)

```
Startup finished in 3.932s (kernel) + 13.569s (userspace) = 17.501s
graphical.target reached after 13.565s in userspace.
```

**Caveat:** the journal holds a single boot, and it is the image's **first boot**. Several of
the slowest entries are one-offs that will not run again. They don't count as trim savings.
Read blame with care:

| Blame entry | Steady state? |
|---|---|
| `armbian-resize-filesystem` 6.5 s | **once** (removed itself). It alone held `multi-user.target` until 13.5 s |
| `user@0` 5.1 s, root sessions on tty1 and ttyS0 | **once** (Armbian first-login autologin, since removed) |
| `armbian-firstrun` | **once** (disabled) |
| `ldconfig` 1.0 s, `systemd-update-done`, `journal-catalog-update` | only after `/usr` changed (first boot after package installs) |
| `systemd-machine-id-commit` 0.6 s, `systemd-sysusers` | first boot |
| `apt-daily-upgrade` 3.2 s, `logrotate` 1.7 s, `man-db` 0.9 s | **not boot**: timers that fired 15 min to 1 h later (`LAST` column of `list-timers`) |
| `console-setup` 4.1 s | every boot (setupcon, CPU only, not on the critical chain) |
| `systemd-modules-load` 2.1 s | every boot: the UWE5622 Wi-Fi/BT modules upload chip firmware |
| `armbian-zram-config` 1.5 s → `armbian-ramlog` 0.6 s → journald | every boot. This is the critical chain to `sysinit.target`, and it is kept |

Kernel and initramfs, from kernel log source timestamps (`_SOURCE_MONOTONIC_TIMESTAMP`; the
journal's receive stamps for early lines are all ~9 s and useless):

| t (s from kernel start) | Event |
|---|---|
| 0.63 | initramfs unpack starts |
| 1.03 | SD card (`mmcblk0`) detected |
| 1.33 | `Run /init` (initramfs) |
| 3.28 | root ext4 mounted by the initramfs |
| 3.93 | systemd starts on the real root (= the "kernel" 3.932 s) |

**The initramfs costs ~2.6 s.** MMC and ext4 are built in, so it does nothing this system needs.

Userspace, from unit start/finish timestamps (U = userspace start):

| U+ (s) | Event |
|---|---|
| 1.37 | first units (systemd init, generators) |
| 1.51–1.98 | `keyboard-setup` (Before=local-fs-pre) |
| 1.59–3.68 | `systemd-modules-load` (BT + Wi-Fi modules, WCN firmware upload 2.33–3.37) |
| 2.78 | `local-fs.target`: **ember.service could start here** |
| 3.34 | panfrost initialised (`renderD128`), right after the WCN firmware upload finished |
| 3.58 | `dw_hdmi` CEC registered (`/dev/cec0`) |
| 4.33–4.98 | log2ram; journald starts 4.99 |
| 7.04 | `basic.target`: where a default-dependency service would start |
| 7.7 | Ethernet carrier |

Below the kernel, **pre-kernel time is not measured** (nothing in Linux sees it). Estimates:
- BROM + SPL DRAM init: ~0.5 s.
- U-Boot `bootdelay=1`: 1 s. It is compiled in (`CONFIG_BOOTDELAY=1`). The env lives in FAT
  (`CONFIG_ENV_IS_IN_FAT`), but the card has only an ext4 partition, so `saveenv` can't persist
  a change.
- `boot.scr` loads `Image` (34 MB, uncompressed) and `uInitrd` (17 MB). The SD card runs at
  high-speed 50 MHz, 4-bit. Measured with O_DIRECT reads: 23.8 MB/s, so 1.48 s + 0.73 s.

Pre-kernel total ≈ **3.7 s** today.

App start, measured with `systemd-run` as user ember with the service's groups (`--drm --shot`
offscreen, warm page cache): EGL/GL is up **0.36 s** after exec. A cold boot also reads the
binary, libmpv and Mesa from the SD. Mesa is libgallium 35 MB plus libLLVM 123 MB, of which
~54 MB are file-backed pages touched per docs/pi-app.md. At 23.8 MB/s that is **+1 to +2 s**
of reads, partly overlapping other boot I/O.

## Trim

### Services stage (`boot-trim.sh apply`): applied, effective at the next boot

```
keyboard-setup.service:  enabled -> masked     console keymap only; Before=local-fs-pre, though tmpfiles-setup-dev gated that point last time
console-setup.service:   enabled -> masked     4.1 s setupcon, console font only
systemd-binfmt.service:  static  -> masked     only registers python3.13 .pyc execution
bluetooth.service, sprd-bluetooth.service: enabled -> disabled   no BT remote
rsyslog.service:         enabled -> disabled   duplicates journald (persistent, synced by log2ram)
wpa_supplicant.service:  enabled -> disabled   D-Bus instance, no Wi-Fi configured (netplan Wi-Fi uses its own unit)
e2scrub_reap.service, e2scrub_all.timer: enabled -> disabled     LVM only
apt-daily.timer, apt-daily-upgrade.timer, man-db.timer: enabled -> disabled   background work during playback
```

```diff
--- /etc/modules-load.d/uwe5622-wireless.conf
+++ /etc/modules-load.d/uwe5622-wireless.conf (new)
-hci_uart
-bnep
-rfcomm
-sprdbt_tty
+#hci_uart # ember boot-trim: no Bluetooth
+#bnep # ember boot-trim: no Bluetooth
+#rfcomm # ember boot-trim: no Bluetooth
+#sprdbt_tty # ember boot-trim: no Bluetooth
 sprdwl_ng
--- /dev/null
+++ /etc/modules-load.d/ember.conf (new)
+# ember boot-trim: load what ember.service waits on before anything slow
+panfrost
+dw_hdmi_cec
--- /etc/cron.d/armbian-updates
+++ /etc/cron.d/armbian-updates (new)
-@reboot root /usr/lib/armbian/armbian-apt-updates
+#@reboot root /usr/lib/armbian/armbian-apt-updates # ember boot-trim
 @daily root /usr/lib/armbian/armbian-apt-updates
--- /dev/null
+++ /etc/systemd/system.conf.d/ember-boot.conf (new)
+# ember boot-trim
+[Manager]
+ShowStatus=no
```

(`ShowStatus=error` until 2026-11-30: it still printed `[FAILED]` lines on tty1, which the owner
saw on the first eMMC boot. See "Boot splash and a silent console" below.)

**Kept on purpose:**
- networking: `systemd-networkd`, `resolved`, netplan, `networkd-wait-online` (it delays only
  `multi-user.target`, which nothing user-visible waits for), and the Wi-Fi driver
  `sprdwl_ng` (Wi-Fi is the backup link);
- `ssh`, `serial-getty@ttyS0` (debug console);
- `systemd-timesyncd`, `fake-hwclock` (no RTC battery);
- zram: `armbian-zram-config`;
- log2ram: `armbian-ramlog` plus **cron**. `cron.daily/armbian-ram-logging` syncs
  `/var/log` to disk and `cron.d/armbian-truncate-logs` runs every 15 min, so cron must stay;
- `journald` (persistent `/var/log/journal`, on the log2ram zram);
- `logrotate`, `fstrim`, `dpkg-db-backup`, `armbian-hardware-optimize`, `-monitor`,
  `-led-state`, `-console-loglevel`;
- `systemd-random-seed`, `pstore`.

Undo: `sudo boot-trim.sh undo`. It re-enables or unmasks exactly the recorded previous states
(kept in `/var/lib/ember-boot-trim/units`) and restores or removes the four files (backups
under `/var/lib/ember-boot-trim/files/`). The round trip `apply → undo → apply` was run on the
Pi, and `plan` showed the original states after `undo`.

### Boot stage (`boot-trim.sh apply --boot [--no-initrd]`): applied on the eMMC (diff below is the original SD-era plan; the silence args came 2026-11-30)

This stage touches only `armbianEnv.txt`, `fixup.cmd` and `fixup.scr` in the boot directory.
`boot.cmd`/`boot.scr` are left alone: they are Armbian's and get regenerated. The exact diff
on the dev Pi (`plan --boot --no-initrd`):

```diff
--- /boot/armbianEnv.txt
+++ /boot/armbianEnv.txt (new)
-rootdev=UUID=37e8e492-935b-40b1-8df8-7c3573ad8370
+rootdev=PARTUUID=d17af890-01
 rootfstype=ext4
 usbstoragequirks=0x2537:0x1066:u,0x2537:0x1068:u
+extraargs=vt.global_cursor_default=0
--- /dev/null
+++ /boot/fixup.cmd (new)
+# ember boot-trim: boot without the initramfs (root=PARTUUID from armbianEnv.txt).
+# Undo: sudo boot-trim.sh undo --boot   (or delete fixup.scr and fixup.cmd from this directory)
+echo "ember: booting without initramfs"
+load ${devtype} ${devnum} ${kernel_addr_r} ${prefix}Image
+booti ${kernel_addr_r} - ${fdt_addr_r}
+echo "ember: booti without initramfs failed; normal boot"
  + mkimage -C none -A arm -T script -d /boot/fixup.cmd /boot/fixup.scr
```

The PARTUUID is read from `findmnt /` at apply time, so on the eMMC it is the eMMC's.

How it works:
- **`rootdev=PARTUUID=`**: the kernel resolves `PARTUUID=` itself. `UUID=` needs an
  initramfs. initramfs-tools also accepts `PARTUUID=` (`scripts/functions`, the
  `LABEL=|UUID=|PARTLABEL=|PARTUUID=` case), so this change is safe on its own.
  `CONFIG_DEVTMPFS_MOUNT=y`, so `/dev` exists without the initramfs.
- **`vt.global_cursor_default=0`**: no blinking cursor on tty1 before ember takes the screen.
  The kernel is already at `loglevel=1`, and `ShowStatus=error` (above) silences systemd's
  status lines, so `quiet` would add nothing.
- **`--no-initrd`**:
  - Armbian's `boot.cmd` sources `${prefix}fixup.scr` after the device tree and `bootargs`
    are ready, and before it loads `uInitrd`. Our `fixup.scr` loads `Image` and runs
    `booti … - …` without a ramdisk.
  - If `booti` returns (load error), `boot.cmd` carries on with the normal initramfs boot.
  - Without the initramfs, the kernel mounts root read-only and `systemd-fsck-root` checks it
    before `systemd-remount-fs`, as the initramfs did.
  - The script refuses to run if a `fixup.scr`/`fixup.cmd` exists that isn't ours, if
    `boot.cmd` doesn't source `fixup.scr`, or if the boot directory is on a read-only or
    foreign mount.
- **Backups**: under `/var/lib/ember-boot-trim/files/`, plus `armbianEnv.txt.ember-orig`
  next to the original. That second copy is so the card can be fixed from the laptop.
- **Undo**: `sudo boot-trim.sh undo --boot`.
- **Tested on a copy, not on `/boot`**: `BOOT_DIR=~/pi-boot/bootcopy` with copies of
  `boot.cmd`, `boot.scr` and `armbianEnv.txt`, then `apply --boot --no-initrd` → `plan`
  (reports "already applied") → `undo --boot`. `mkimage -l` reads `fixup.scr` as an
  "ARM Linux Script". After undo, all three files' md5 matched the originals. The real
  `/boot` is untouched.

**Recovery if the Pi doesn't come up** (for example a root-mount hang, because `rootwait`
waits forever): put the SD card in the laptop and, in its root partition's `/boot`, delete
`fixup.scr` and `fixup.cmd`, then `mv armbianEnv.txt.ember-orig armbianEnv.txt`. Once the
system lives on the eMMC, boot any SD card instead. The H6 BROM tries SD before eMMC. Then mount
the eMMC root and do the same there.

**U-Boot `bootdelay` (−1 s) is not in the script.** The delay is compiled in, and the env can't
be saved (it is FAT-backed, and there is no FAT partition). The fix is a U-Boot rebuild with
`CONFIG_BOOTDELAY=0`. Do not use `-2`: that removes the chance to interrupt on the serial
console. The rebuilt `u-boot-sunxi-with-spl.bin` must then be written at 8 KiB on the **boot
device**:

```sh
dd if=u-boot-sunxi-with-spl.bin of=/dev/<boot-disk> bs=1k seek=8 conv=fsync
```

That write is raw and outside any filesystem, so it is left to the owner. On the dev SD,
`<boot-disk>` is the disk behind `findmnt /`, never the eMMC. Armbian's
`linux-u-boot-*` package upgrade would overwrite it again. Undo: `dd` the stock
`/usr/lib/linux-u-boot-current-orangepi3-lts/u-boot-sunxi-with-spl.bin` back the same way.
A compressed kernel (`Image.gz` with `kernel_comp_addr_r`) could shave part of the 1.5 s
`Image` load. It is untested, and on the eMMC the load is short anyway.

## Boot splash and a silent console (2026-11-30)

The owner saw a console error line on the first eMMC boot (`console=tty1` + `ShowStatus=error`:
`SELinux: Could not open policy file …` and `[FAILED] Failed to start …`, read back from
`/dev/vcs1`). Now nothing text reaches HDMI, and an Ember logo with three amber loading dots
covers early boot through to Home.

**Silence** (`boot-trim.sh apply --boot`, plus the services stage for `ShowStatus=no`):
- `console=serial` in `armbianEnv.txt`, the supported switch. Armbian's `boot.cmd` turns `both`
  (its default) into `console=ttyS0,115200 console=tty1`, and `serial` into the ttyS0 one only.
  The kernel console, fsck and the emergency shell (all on `/dev/console`) stay on the serial port
  and in the journal.
- `extraargs` gains `quiet systemd.show_status=false logo.nologo` (`vt.global_cursor_default=0`
  was already there); `consoleblank=0` comes from `boot.cmd` and stays. `quiet` comes after
  Armbian's `loglevel=1`, so the serial console now shows warnings too.
- fbcon never takes over: with deferred takeover and nothing written to tty1 it stays unbound
  (`/sys/class/vtconsole/` lists only the dummy console; `/sys/class/tty/console/active` is
  `ttyS0`). getty@tty1 stays dropped by ember.service's `Conflicts=`.
- Undo: `boot-trim.sh undo --boot` restores the pre-trim `armbianEnv.txt` (eMMC UUID,
  `console=both`) and removes `fixup.scr` together, which is the stock initramfs boot. That was
  tested on a copy (`BOOT_DIR`), with md5 identical after apply → plan → undo.

**ember-splash** (`crates/ember-splash`, `/opt/ember/bin/ember-splash`, 660 KB, links only
libc/libm/libgcc_s; `ember-splash.service`):
- `Type=notify`, `DefaultDependencies=no`, runs as root and starts about 1 s after init. The
  display card (built-in sun4i-drm) exists before init.
- Shares ember-app's `kms/output.rs` (`#[path]`) for card, mode and plane choice (plane 43).
- **EDID first.** It forced-probes (as master) every 150 ms for up to 2 s until 1080p is listed.
  The boot-time EDID read behind the soundbar fails, and it reads ~1.7 s after the splash
  starts (~4.1 s since boot).
  - **This is not only about the mode list.** dw-hdmi picks **HDMI vs DVI** mode (audio,
    infoframes) when the encoder is enabled. ember-app's later commit of the same mode is only
    a plane update, so whatever the splash enabled stays.
  - **Measured on an earlier build:** it showed the CEA 1920x1080@60 timing at once, without
    an EDID. That left the transmitter in **DVI mode** for the whole session: dw-hdmi
    `FC_INVIDCONF` (regmap `6000000.hdmi` register 0x1000) read 0x70 instead of 0x78.
  - **Fallback (untested on hardware):** with no EDID after 2 s it shows CEA 1080p anyway,
    keeps probing for 2 s more, and on success switches the CRTC off and on
    (`Output::reenable`, a sink resync) before letting go.
- One ARGB dumb buffer: e_base, the pre-scaled logo (`assets/icons/ember_logo_224.png`), and
  dots blended on the CPU. One modeset, then `DROP_MASTER`, then `/run/ember-splash.hold` is
  removed.
- The dots animate by writing their 68x12 box straight into the scanned-out buffer at ~30 Hz.
  That needs no commits and no master. 108 ms of CPU and 2 MB peak memory over a 3 s run.
- **Why drop master before ember opens the card:** a fresh `open()` becomes DRM master only
  while nobody is, and an fd opened under another master cannot `SET_MASTER` later without
  CAP_SYS_ADMIN (ember runs as `User=ember`).
  - The splash is `Type=notify` and sends READY right after its own open. ember.service
    (`Wants=`+`After=`) execs then, builds its Shell, and waits in
    `output::wait_for_splash()` while `/run/ember-splash.hold` exists. The wait is at most
    6 s, and is skipped once the pid in the file is gone. Only then does ember open the card,
    so its open is master.
  - Loading ember's binary and database overlaps the splash's EDID wait. On the measured boot
    ember got there after the release and didn't wait at all; on a `restart` it waits ~20 ms.
- The splash keeps its fd open (closing it would remove its framebuffer and switch the plane
  off; the last close would bring fbcon back). It watches plane 43 every 50 ms and exits once
  another framebuffer is there. With no taker it gives up after 2 min; on SIGTERM it does
  `CLOSEFB` first.
- `ember-splash --shot FILE.png` (root) reads back whatever is scanned out on the topmost
  plane. It uses GETFB2, a dma-buf export and mmap, so it works for ember-app's GBM buffers
  too. It takes ~2.7 s per grab.

**The app side** (`crates/ember-app/src/boot.rs`, `ember_core::boot`):
- The same geometry, colours and dot phase. The phase comes from `CLOCK_MONOTONIC`, which both
  processes share, so the dots continue.
- The logo is decoded before the first frame (`boot::preload`).
- The overlay stays over Home until the current spotlight's backdrop and logo are decoded, or
  at most 2 s after the first frame. It then fades out over 300 ms (ease-out). A key skips to the
  fade. While it shows, Home is drawn underneath so its art loads.
- `--loading` shows it on the desktop (with `--shot`, it holds). `EMBER_LOADING_HOLD=1` holds
  it on the Pi so the scanout can be read back.
- Logs: `ember: first frame at …`, `home ready at … (capped: why)`, `home shown at …`, all in
  seconds since boot.

**Measured on the Pi** (eMMC, projector and soundbar off, s since kernel start; the
`first frame` lines use CLOCK_MONOTONIC):

| | baseline (no splash, console=both) | early CEA splash (DVI bug) | final |
|---|---|---|---|
| splash first frame | (none: fbcon text, see above) | 2.426 | 4.158 (EDID after 1.72 s) |
| ember exec | 3.572 | 3.495 | 3.482 |
| ember first frame | 5.517 | 5.376 | 5.456 |
| splash hands over | | 5.414 | 5.510 |
| Home shown (end of the 300 ms fade) | 7.751 (2 s cap) | 7.627 (2 s cap) | 7.715 (2 s cap) |
| HDMI mode (0x1000 bit 3) | | DVI (0x70) | HDMI (0x78) |

- `systemctl restart ember` (EDID already good): the splash shows 0.17 s after the start, ember
  waits 20 ms for it, ember's frame follows 0.45 s later, and Home shows 1.67 s after that
  without the cap.
- **Home with its backdrop at 5.6–6.0 s (fixed the same day).** The first version held Home
  until the 2 s cap on every cold boot, which put Home at ~7.7 s instead of ~5.5 s.
  - **Cause**, measured with `EMBER_IMG_TIMING=1` (logs each decode, its queue wait and the
    texture upload): the art is read from the local cache (`~/.cache/ember/ui-art`). Spot 0's
    backdrop is a **1280x720** JPEG. `Fit::Cover` into the 1500x1080 box upscaled it on the CPU
    with a CatmullRom `resize` to 1920x1080, taking **2.0 s** at boot (1.4 s warm). A
    1920x1080 source needs only a crop: 0.35 s.
  - **Fix** (`crates/ember-render/src/images.rs`):
    - A Cover upscale now crops the covered part at the source's resolution (1000x720 here),
      and the GPU stretches it when drawing: 130–170 ms.
    - Downscales use `imageops::thumbnail` (area average), which is faster than CatmullRom and
      a good minification filter.
    - `home_ready` asks for the current spot's backdrop and logo before Home's neighbour
      prefetches, so they decode first.
  - Final cold boot: splash 4.29, ember first frame 5.46, Home ready 5.66 (backdrop and logo
    uploaded, so the fade shows them), Home shown 5.98 s. A warm restart reaches Home 0.37 s
    after ember's first frame.
- Idle after boot: ember-splash has exited (108 ms CPU and 2 MB peak over its run), and the
  loading overlay is done. Idle CPU is therefore unchanged by construction; there is no
  before-number. ember measured 0.9 % of a core over 30 s on Home (the spotlight auto-cycle). `/dev/vcs1` is empty, and `systemctl --failed` lists nothing.
- On `systemctl restart ember`, the splash bridges the restart too (Wants= pulls it in):
  logo 0.16 s after the start, ember's frame 0.6 s later.

## Estimate

Times are from **kernel start** (what `systemd-analyze` and `ExecMainStartTimestampMonotonic`
measure). Pre-kernel time is a separate column. These are estimates built from the measured
first boot and the start/finish table above (blame is not additive). Unverified assumptions
are marked (?).

| Configuration | ember exec | Home on screen | + pre-kernel = power-on to Home |
|---|---|---|---|
| ember enabled, no trim | 3.93 + 3.6 (CEC node) ≈ **7.5 s** | ≈ 8–9.5 s | + 3.7 ≈ **12–13 s** |
| + services stage | 3.93 + 2.8 ≈ **6.7 s** (panfrost/CEC loaded before the WCN firmware (?)) | ≈ 7.2–8.7 s | + 3.7 ≈ **11–12.5 s** |
| + boot stage `--no-initrd` | ~1.4 + 2.8 ≈ **4.2 s** | ≈ **4.7 s** warm … 6.2 s cold page cache | + 3.0 (no uInitrd load) ≈ **8–9 s** |
| + U-Boot `bootdelay=0` | same | same | + 2.0 ≈ **7–8 s** |
| on the eMMC (HS200, est. ≥ 4× the SD's 23.8 MB/s (?)) | ≈ 4.0 s | ≈ 4.5–5 s | + ~1.2 ≈ **6 s** |

Notes on the estimate:
- "Home on screen" = exec + 0.36 s to GL (measured) + first frame. A cold boot adds the SD
  reads of Mesa/libLLVM. A Mesa built without LLVM (`tools/pi/build-mesa.sh`) would remove
  most of that and also fix the RSS target.
- Userspace up to `local-fs.target` (2.8 s) is first-boot data. Steady state should be a bit
  faster (?): the 1.37 s before the first unit included first-boot generator and machine-id work.
- `ember.service` could also drop `After=local-fs.target` (keeping `systemd-remount-fs`).
  `local-fs.target` waits on `tmp.mount`, which the app doesn't need at Home. That is
  about −0.8 s, but left in for safety until the reboot test shows the remaining chain.
- **Verdict:** ≤ 5 s from kernel start looks reachable with both stages. ≤ 5 s from power-on
  is not reachable on this SD card: pre-kernel alone is ~3 s even with the initramfs gone. It
  needs the eMMC plus `bootdelay=0`, and even then it is tight (~6 s).
- Projector/soundbar HDMI sync time comes on top of everything and is outside our control.

## Reboot test (for the coordinator, later)

**Before the reboot:**

1. Make sure nothing else holds the display: stop every worker's app instance by PID
   (`tools/pi/deploy-app.sh stop`, etc.) and any `mpv`.
2. Turn the projector **and** soundbar on (cold-boot EDID path). Have both remotes ready.
3. Install the current binary and enable the service:
   ```sh
   tools/pi/cross-build-app.sh
   tools/pi/install-service.sh --push --bin build/pi/ember-app --enable
   ```
4. Optionally the boot stage: first `ssh … 'sudo ~/pi-boot/tools/boot-trim.sh plan --boot --no-initrd'`,
   then `apply --boot --no-initrd`. The safest order is to do the first reboot with the
   services stage only (already applied) and the boot stage on a second reboot, so a failure
   points at one change.
5. `ssh … sudo reboot` for the systemd-side numbers. For the power-on number:
   `sudo poweroff`, wait for the LED, unplug and replug the power, and film the projector from
   plug-in to Home with a phone.

**After it comes up** (ssh):

```sh
systemd-analyze                                         # kernel should drop to ~1.4 s with --no-initrd
systemctl show ember -p ExecMainStartTimestampMonotonic -p NRestarts -p ActiveState
systemd-analyze critical-chain ember.service
systemctl show dev-ember-gpu.device dev-ember-cec.device -p ActiveEnterTimestampMonotonic
journalctl -b -u ember -o short-monotonic | head -40   # mode 1920x1080@60, ember-input grabbed …, no "no connected display"
systemd-analyze blame | head -25
systemctl is-active getty@tty1                          # inactive
ls -l /dev/ember/ /sys/class/drm/card*-HDMI-A-*/status  # gpu/cec links; status group video, g+w
cat /proc/cmdline                                       # root=PARTUUID=… with the boot stage
```

Correctness checks:
- `ip addr show end0`
- `timedatectl` (NTP synchronized after a while)
- `swapon --show` (zram0)
- `findmnt /var/log` (zram1, log2ram)
- `journalctl -b -p err`
- `ip link show wlan0` (the Wi-Fi driver must still load without the BT modules)
- `systemctl --failed`

Behaviour checks:
- Both remotes navigate Home.
- A UI sound plays on the first key press. Posters/picons load once the network is up (not
  left blank).
- Settings → Power → Restart Ember comes back (`NRestarts` unchanged; same PID).
- `sudo systemctl kill -s KILL ember` brings it back within ~1 s (`NRestarts` +1).
- With the projector off at boot, the app keeps restarting every second, then comes up when
  the projector is switched on.

Report the ember exec time
(`ExecMainStartTimestampMonotonic`/1e6, in seconds since kernel start) and the video
power-on → Home time against the table above.

**If it fails:**
- ssh still works: `sudo ~/pi-boot/tools/install-service.sh --disable`,
  `sudo ~/pi-boot/tools/boot-trim.sh undo [--boot]`, reboot.
- No ssh after the boot stage: use the SD-card recovery above.

## Proposed changes for other owners (not made here)

- **integrate (ember-app):**
  - Log one line with `CLOCK_MONOTONIC` at the first page flip
    (`ember: first frame at 4.71 s since boot`). journald's receive timestamps are wrong for
    anything logged before journald starts (~5 s into userspace), so this is the only precise
    "Home on screen" number.
  - Also send `sd_notify READY=1` there; the unit then becomes `Type=notify`.
  - Wait for a connected sink instead of exiting with "no connected display" (Restart=always
    covers it for now).
- **ember-input:** open `/dev/cec0` on hotplug as well, not only at start. The unit waits for
  it today, for up to 8 s.
- **art fetch:** check that poster/picon downloads that fail before the network is up are
  retried later and not cached as failures. It matters now that the app starts ~5 s before
  the Ethernet link.
- **tools/pi/deploy-app.sh:** refuse to `run` (or `systemctl stop ember` first) while
  ember.service is active; two DRM masters can't run at once.

## Moving to the eMMC

Planned after V1: Armbian on the eMMC replaces LibreELEC (a verified full backup exists).
Nothing in this doc writes to the eMMC today.

To carry over (or rebuild) on the new install:

1. **Packages**: the runtime list in docs/phase0-pi.md (Mesa/EGL/GBM, `libdisplay-info2`,
   the libraries in `build-media.sh`) and `u-boot-tools` for the boot stage.
2. **`/opt/ember`**: the patched FFmpeg/mpv (`tools/pi/cross-build-media.sh --install`), the lean
   Mesa in `/opt/ember/mesa` (`tools/pi/build-mesa.sh`, then `install-service.sh --mesa
   build/pi/ember-mesa-aarch64.tar.xz`; ember.service loads its `env`, docs/pi-mesa.md), and
   `bin/ember-app` (`install-service.sh --bin`).
3. **`~ember/.config/ember/`** (`config.toml`, mode 0600, secrets): copy with permissions
   intact and never print it.
4. **`~ember/.local/share/ember/`**: `ember.db` and `picons/`. `~ember/.cache/ember/` (art) is
   optional and refills by itself.
5. **`/etc/asound.conf`**: `install-service.sh --asound`.
6. **The service**: `install-service.sh --bin … --enable`. It creates user `ember`, the
   groups, udev rules, sudoers and side slice. `--push --bin build/pi/ember-app` also installs
   `build/pi/ember-splash` as `/opt/ember/bin/ember-splash` (or `--splash FILE`) and the
   `ember-splash.service` unit; without the binary ember still starts, just with no splash.
7. **The trim**: `boot-trim.sh apply`, then (after a good reboot) `boot-trim.sh apply --boot
   --no-initrd`. The boot stage also silences the HDMI console (`console=serial`, `quiet`,
   `systemd.show_status=false`, `logo.nologo`; "Boot splash and a silent console"). Both read their targets from `findmnt /`, so they pick the eMMC automatically.

Open questions:
- **`armbian-install` vs `dd` of the SD.**
  - `armbian-install` ("boot from eMMC, system on eMMC") makes a fresh filesystem with new
    UUIDs/PARTUUIDs and writes U-Boot to the eMMC. That is cleaner.
  - A `dd` of the SD clones the UUID **and** the PARTUUID. With the old SD inserted later,
    two disks claim the same root and the boot is undefined. If dd'ing, regenerate both
    (`tune2fs -U random`, `sfdisk --disk-id`) and update `armbianEnv.txt` before the first
    boot.
- **U-Boot placement on the H6 eMMC.**
  - Armbian writes SPL+U-Boot at 8 KiB of the eMMC user area, which the H6 BROM reads. Check
    whether the BROM tries the `mmcblk2boot0` hardware boot partition first, and whether
    LibreELEC left anything there.
  - Also check the eMMC's boot-partition config (`mmc extcsd read`) before writing, so a
    stale boot0 loader can't win.
  - The BROM order is SD → eMMC, so an SD rescue card always takes precedence. Keep one.
- **`bootdelay=0` U-Boot build**: it has to go onto the eMMC the same way. Armbian package
  upgrades (`linux-u-boot-*`) put the stock one back.
- **eMMC speed**: the estimate assumes HS200 at several times the SD's 23.8 MB/s. Measure
  with `dd iflag=direct` of the kernel image once there.
