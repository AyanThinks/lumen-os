# 07 — Threat Model

Method: assets → adversaries → trust boundaries → STRIDE per boundary → mitigations → residual risk. It is reviewed at every phase exit.

## 1. Assets
| Asset | Why it matters |
|---|---|
| User files and home volume | Confidentiality, integrity, availability (ransomware) |
| Credentials: login password, disk keys, Wi-Fi PSKs, app tokens, clipboard | Account and data takeover |
| System image and boot chain | Persistence, rootkits |
| Input stream (keyboard, pointer) and screen contents | Keylogging, screen scraping, phishing overlays |
| Device sensors: mic, camera, location, Bluetooth | Privacy |
| Update and package channels | Supply-chain compromise of every install |
| User trust in UI (prompts, Control Center tiles) | Spoofed consent prompts |

## 2. Adversaries
| ID | Adversary | Capability assumed |
|---|---|---|
| A1 | Malicious/compromised **native app** | Arbitrary code in its own sandbox |
| A2 | Malicious **Windows/Linux-compat app** | Arbitrary code inside the compat sandbox |
| A3 | **Network attacker** (same LAN or MITM) | Read/modify/inject packets |
| A4 | **Malicious peripheral** (USB, Thunderbolt/PCIe, BT) | DMA attempts, malformed descriptors, HID injection |
| A5 | **Thief / evil maid** | Physical access to a powered-off or locked device |
| A6 | **Compromised update mirror / repo** | Serves arbitrary bytes |
| A7 | **Malicious web content / document** | Exploits parsers in apps (thumbnailers, previewers) |
| A8 | **Compromised driver** (via A4/A7) | Code execution in a driver host |

Out of scope: nation-state firmware implants, physical attacks on a running unlocked machine (cold boot is partially in scope via TPM + memory encryption where available), side channels beyond standard mitigations.

## 3. Trust boundaries
```
 [Firmware/UEFI] ─B1─► [Loader] ─B1─► [Kernel] ─B2─► [System services, driver hosts]
                                          │                      │ B3 (IPC caps)
                                          └──B2──► [App sandboxes: native | Linux-compat | Wine]
 [Devices] ─B4 (IOMMU, driver host)─► kernel     [Network] ─B5─► netd / apps
 [Update servers] ─B6 (signatures)─► updated/pkgd     [User] ─B7 (secure UI)─► Gate/compositor
```

## 4. STRIDE analysis and mitigations
| Boundary | Threat (STRIDE) | Mitigation |
|---|---|---|
| B1 boot | **T**ampered loader/kernel | UEFI Secure Boot. Loader verifies the Ed25519 kernel signature. Measured boot into TPM PCRs. The disk key is sealed to PCRs, so a tampered chain can't unlock the disk. |
| B1 | **E** rollback to a vulnerable signed version | Anti-rollback counter in TPM NV / signed version floor in the loader |
| B2 kernel API | **E** kernel exploit | Rust. Minimal syscall surface (< 40 calls). Syscall fuzzing (syzkaller-style) in CI from Phase 2. SMEP/SMAP/UMIP, KASLR, W^X, guard pages, CET shadow stacks where supported. |
| B2 | **I** info leak / side channel | Kernel page-table isolation where the CPU is affected. Speculation barriers on capability lookup. Zero pages on allocation. |
| B3 IPC | **S/E** confused deputy, forged handles | Capabilities are unforgeable kernel objects with rights masks. Services check the *caller's* capability, never a client-supplied identity. IPC schemas are generated (no hand-parsing). |
| B3 | **D** service flooding | Per-client quotas on rings and memory. The scheduler gives services budgets. |
| App sandbox (A1/A2) | **I** reading other apps' files | No ambient FS. Portals hand out per-file capabilities. Home subdirectories are per-app containers. |
| App sandbox | **S** spoofing system UI (fake login/UAC, fake tiles) | Gate prompts run on a **secure desktop** (compositor-owned layer apps can't draw over, shown with a dimmed backdrop and a unique per-user "security image" the user picks at setup). Controls are rendered by the shell from data. Apps can't draw tiles. Fullscreen apps can't hide the taskbar's secure indicator during prompts. |
| App sandbox | **I** keylogging / screen scraping | Wayland model: apps receive input only when focused. Global hotkeys need a capability and go through the shortcut engine. Screen capture needs a portal + consent + a persistent on-screen indicator. |
| App sandbox | **I** clipboard sniffing | Clipboard read only on user paste or for a focused app. History excludes items flagged sensitive. Background read needs a capability. |
| App sandbox | **I** mic/camera/location | Capability + per-app consent, a hardware-indicator-backed privacy dot in the taskbar, and per-session revoke from Control Center. |
| B4 devices | **T/E** DMA attack (A4) | IOMMU on by default with per-driver domains. Thunderbolt devices are blocked until the user authorizes them (while unlocked). Pre-boot DMA protection via firmware where available. |
| B4 | **E** malformed USB descriptors | Parsers in Rust in the driver host. Crashes only kill the host. Fuzzing corpus. |
| B4 | **S** BadUSB HID injection | A new keyboard-class device while the screen is locked is ignored. While unlocked, a "New keyboard detected: type the shown code" challenge is optional (setting). |
| B5 network | **I/T** MITM | TLS 1.3 (rustls) for all system traffic with pinned keys for update servers. DNS-over-HTTPS optional. Inbound firewall default deny. |
| B5 | **I** telemetry leakage | No telemetry until opt-in. Zero-connection first boot is enforced by a CI test that fails on any packet. |
| B6 updates (A6) | **T** malicious update | TUF-style metadata (root/targets/snapshot/timestamp roles, threshold signatures, expiry → freeze-attack detection). Image verified by Merkle root before slot switch. Reproducible builds published. |
| B6 | **D** bricking by bad update | A/B slots with automatic fallback (ADR-012) |
| B7 user | **R** "I didn't approve that" | Gate logs every privilege grant to an append-only local audit log, visible in Settings ▸ Privacy ▸ Activity |
| Evil maid (A5) | **I** offline disk read | Full-disk encryption (TPM + PIN optional for high-security). Hibernation image encrypted. |
| Driver host (A8) | **E** pivot from driver | Driver hosts hold only their device's capabilities. No FS or network capabilities unless the driver needs them (NIC driver ≠ netd). |
| Parsers (A7) | **E** thumbnailer exploits | Thumbnailers/previewers run in per-file throw-away sandboxes with no capabilities except an input buffer and an output image buffer |
| Wine bottles (A2) | **E** Win32 malware | Each bottle is a sandbox with its own capability set. No access to home outside portals. Windows-style "drive C:" is a per-bottle volume. |

## 5. Residual risks (accepted, documented to users)
- A compromised *Linux DRM driver code* in the GPU host has broad GPU access. The IOMMU limits it to GPU domains, but it can read other apps' GPU memory. Mitigation: GPU host minimization and future per-context GPU isolation.
- An unlocked machine in an attacker's hands is mostly game over. Session timeout and lock-on-lid-close are on by default.
- Users can disable Secure Boot to run their own kernels. That's intended user ownership. The UI shows the boot state in Settings ▸ Security.

## 6. Security engineering process
Threat model review at each phase exit. `cargo deny` / `cargo audit` in CI. Fuzzing targets for every parser (IPC schemas, FS on-disk format, USB descriptors, image/font decoders). A secret-scanning pre-commit hook. A coordinated disclosure policy (`SECURITY.md`) before the first public build.
