# Phase 5: packages, compatibility, updates

## Goal
Make Lumen able to change safely after it is installed:
- signed packages that install, run and roll back
- signed A/B system updates that roll back on their own when an update fails to boot
- a first, honestly scoped, ability to run Linux and Windows binaries that were not built for Lumen

## Scope decisions (made up front, and why)

| Decision | Why |
|---|---|
| **One signed container format** (`.lpk`) for apps *and* system updates. It is a ustar archive holding `manifest`, `manifest.sig` (Ed25519 over the manifest) and payload files. The manifest lists the SHA-256 of every payload file. | One verifier, one set of tests. Ed25519 via `ed25519-compact` (no_std, no dependencies). |
| **Keys:** `cargo xtask` generates a development signing key on first build (`target/lumen/keys/`, never committed). Its public key is baked into the loader and the system image (`/etc/lumen/trusted.pub`). | Real signatures and real verification. This is **not** a production root of trust: key custody, rotation and revocation, and Secure Boot db enrolment are Phase 6. |
| **Apps install to `/apps/<name>/`** on Strata through a staging directory plus an atomic rename. The previous version is kept in `/apps/.prev/<name>` for `pkg rollback`. | Strata rename is a single CoW commit, so a crash leaves either the old or the new app, never a mix. |
| **A/B slots live on the EFI System Partition:** `\lumen\slot-a\`, `\lumen\slot-b\` and a 512-byte `\lumen\boot.cfg`. Slot files are **preallocated**, and updates overwrite them in place. | The loader reads and writes them with UEFI's own FAT driver. The OS only needs in-place FAT writes, which is far less risky than FAT allocation. The ESP becomes a real FAT32 image built by a new Rust formatter in `lib/fat` (no mtools here; the installer needs it in Phase 6 anyway). |
| **Boot protocol:** `boot.cfg` holds `active`, `pending` and `tries`. The loader boots `pending` up to 3 times, counting attempts. init confirms a healthy boot (file server up, display up, self-test passed), which makes `pending` the new `active`. A fourth attempt rolls back automatically. | This is ADR-012's protocol. Each attempt is counted *before* the slot runs, so a hang or a crash also counts. |
| **The loader verifies the slot's signed manifest** (Ed25519 with the pinned public key), then the SHA-256 of `kernel.elf` and `initfs.tar` against it. | This replaces Phase 1's build-time pinned hashes and lets updates change the kernel. |
| **Windows compatibility = a Win32 console subset (`winrun`)**, a user-space PE32+ loader. It maps sections at the image base, applies relocations, and resolves imports against built-in `kernel32.dll` shims (console, heap, virtual memory, files through the file server, time, command line). **This is not Wine.** Wine needs a complete Linux personality, which comes first. The test corpus is real PE32+ executables built by clang + lld-link for `x86_64-pc-windows-msvc`. The same files run on Windows. | The roadmap's "Wine runs 20 apps" is not achievable in one phase without the Linux personality. A loader that runs unmodified PE files is the honest first step and exercises the same mechanisms (PE mapping, imports, Win64 ABI). |
| **Linux compatibility = static x86_64 ELF binaries via an in-kernel syscall shim (v0).** About 20 syscalls are covered: memory (`brk`, `mmap` anon, `mprotect`, `munmap`), `arch_prctl` TLS, `write`/`writev`, time, `uname`, `getrandom` and process exit. Everything else returns `-ENOSYS`. Per-thread FS base is saved and restored. The corpus is glibc programs built with `gcc -static`. | ADR-009 puts the Linux personality in a user-space server. That needs syscall-forwarding IPC with register access, which is a Phase 6 kernel feature. The v0 shim is in-kernel, small, and isolated in `kernel/src/linux.rs`, and is a **documented deviation** until that IPC exists. No files, threads, signals or dynamic linking yet. |
| **Programs that write to a console get an output channel.** `sh` asks init (`SPAWN`) to start `winrun` or a Linux binary with a fresh output channel, then prints what arrives. | Least privilege: the binary gets an output channel and, for `winrun`, a file-server channel. Nothing else. |

## File plan
```
lib/lpk/               container, manifest, Ed25519 verify, signing (host), tests incl. tamper cases
lib/fat/               + FAT32 image builder (MBR, ESP type 0xEF) and in-place file overwrite
boot/lumen-boot        A/B selection, boot.cfg, signed slot manifests, cmdline slot=a|b
kernel/src/linux.rs    Linux syscall shim; per-thread FS base; Linux-style initial stack (argv/envp/auxv)
services/fsd           + in-place writes to existing files on /boot
services/init          + boot health confirmation, SPAWN (winrun, linux), launching installed apps
services/sh            + pkg (verify/install/list/remove/rollback), update (apply/status), open, win, linux
apps/hello             a sample app shipped only as a package (not in the initfs)
compat/winrun          PE32+ loader + kernel32 shims
tests/compat/win/*.c   Win32 corpus (clang → .exe)      tests/compat/linux/*.c   Linux corpus (gcc -static)
xtask                  keys, package/update building, FAT32 ESP, phase5 QEMU tests
```

## Acceptance tests (QEMU, plus host unit tests)
1. **Packages:** `pkg verify` accepts `hello.lpk`. A copy with one flipped payload byte, and one with a flipped signature byte, are both rejected. `pkg install` puts it in `/apps/hello`, `pkg list` shows it, and `open hello` launches it as a window. Installing version 2 and then `pkg rollback hello` restores version 1. `pkg remove` deletes it.
2. **Update, success:** `update apply` of a signed update to slot B. A reboot boots B (the loader logs the trial). init confirms, and the next reboot boots B as active.
3. **Update, forced failure:** an update whose init fails is tried 3 times, then the loader rolls back to the last good slot, and the system comes up. An update with a bad signature is refused by `update apply`, and a slot tampered on disk is refused by the loader.
4. **Windows subset:** `win hello.exe`, `args.exe a b`, `heap.exe` (allocate and sort), `files.exe` (CreateFile/WriteFile/ReadFile round trip on Strata) and `time.exe` all print their expected output.
5. **Linux subset:** `linux hello`, `linux args x y`, `linux malloc` (glibc malloc and free over brk/mmap) and `linux printf` (formatted output, TLS errno) all print their expected output. An unsupported syscall is reported, not silently faked.
6. All Phase 1–4 tests still pass.

## Results

`cargo xtask test phase5` ran under QEMU with **TCG**, across **7 boots** of one writable FAT32 ESP image plus one Strata disk: **42 checks**.

In the first full run, 41 passed. The one failure was a harness race: the test waited for init's "confirmed" log line *after* it had already been printed. The harness now checks lines it has already seen, and the final regression run is below. Host tests: `lumen-lpk` 4 (tamper, forgery, unlisted and unsafe paths, 2000 garbage inputs, long ustar paths), `lumen-fat` +1 (the ESP builder, cross-checked by the independent `fatfs` crate, plus in-place writes), and `lumen-ui` expressions.

| Plan item | Outcome |
|---|---|
| 1. Packages | ✅ `pkg verify` accepts a signed package. It rejects one flipped payload bit (`SHA-256 mismatch: bin/hello`) and a package signed by another key (`signature does not verify`). Install / list / `open hello` (the app runs **from Strata**; it isn't in the initfs) / upgrade to v2 / `pkg rollback` to v1 / remove all work. |
| 2. Update, success | ✅ `update apply` writes v2 into slot B. The next boot logs `trying pending slot b (attempt 1 of 3)` and `init: release slot build 2`, and init confirms it. The boot after that uses B as active with no trial. |
| 3. Update, forced failure | ✅ v3 (an initfs without the file server, so it can never become healthy) is staged into slot A. Attempts 1, 2 and 3 run and are not confirmed (power is cut each time). On the 4th boot the loader logs `slot a failed 3 boot attempts: rolling back to slot b`, and the system comes up on build 2. A forged update is refused by `update apply`. A tampered slot manifest is refused by the loader (a new Phase 1 tamper case). |
| 4. Windows subset | ✅ 6/6: `hello.exe`, `args.exe` (GetCommandLineA), `heap.exe` (HeapAlloc + sort), `files.exe` (CreateFileA/WriteFile/ReadFile round trip on Strata, and `GetLastError 2` for a missing file; the shell `cat`s the result), `time.exe` (Sleep(50) → 55 ms, QPF 1 MHz). `missing.exe` is **refused at load time** with `unsupported imports: kernel32.dll!GetVersion`. These are real PE32+ files from clang + lld-link, and the same files run on Windows. |
| 5. Linux subset | ✅ 5/5 static glibc programs from `gcc -static`: puts; argv/envp; malloc over brk and mmap with a 50 000-element qsort; printf with floats plus uname, clock_gettime and TLS errno (`arch_prctl` FS base); and `fork` → `Function not implemented`, with the kernel logging the unsupported syscall. |

**Engineering found on the way**
- **x87/SSE state wasn't saved across context switches.** That was harmless while every Lumen process was soft-float, but wrong once glibc and clang-compiled code arrived. Threads now get an FXSAVE area, plus an FS base for TLS.
- **The first A/B run timed out writing 9.5 MB to the ESP.** Every 60 KB chunk walked the cluster chain by reading the FAT one entry at a time through the disk. Now the FAT is cached in memory (read once, about 760 KB here) and contiguous clusters are merged into single writes.
- The kernel enforces **W^X** for every user mapping, so `winrun` maps each PE section from its own VMO: it fills and patches through a writable staging view, then maps the final view RX or RW.

**Stubbed or deferred (honest list)**
- **Windows:** console programs using a ~25-function kernel32 subset. No GUI, no DLLs, no msvcrt, no threads, no SEH, no registry. This is **not Wine**, and the roadmap's "Wine runs a 20-app list" is **not met**. Wine needs a complete Linux personality first.
- **Linux:** static binaries only. No files beyond stdio, no threads, signals, `fork`/`exec`, or dynamic linking. It is an **in-kernel shim**, a documented deviation from ADR-009 (user-space personality server) until syscall-forwarding IPC exists. An LTP-subset corpus was not attempted.
- **Packages:** there's no Store or GUI, no delta updates, no dependency resolution, and installed apps don't appear in Start (launch them with `open`).
- **Keys:** the development signing key is generated per build tree. Production key custody, rotation and revocation are not done.
- **Boot.cfg** lives on the ESP. Settings has no "Roll back" UI yet (`update rollback` is the shell command).
