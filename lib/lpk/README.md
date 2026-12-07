# lumen-lpk

**Status:** implemented

`.lpk` is the signed container format for both app packages (`kind=app`) and system updates (`kind=system`). It is a ustar archive with:
- `manifest`: `key=value` lines, plus `file=<sha256> <size> <path>` for every payload file
- `manifest.sig`: Ed25519 over the exact manifest bytes (`ed25519-compact`)
- the payload files themselves

`open` accepts a package only if:
- the signature verifies against a trusted key
- every listed file is present with the right size and SHA-256
- there are no unlisted files
- no path is unsafe (absolute, `..`, empty components)

The crate is `no_std + alloc` and total on malformed input. That is covered by unit tests (tamper and forgery cases, 2000 garbage inputs) and by `cargo xtask fuzz`.

Used by `sh` (`pkg`, `update`), `xtask` (building and signing), and indirectly by the loader (which verifies slot manifests with the same key).
