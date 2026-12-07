# fsd

**Status:** implemented (Phase 2 scope)

The file server. It mounts Strata at `/`, the ESP (FAT, read-only) at `/boot`, and snapshots at `/.snap`. Every mutation is committed before the reply. If a disk driver dies, fsd waits for init's replacement, re-attaches, remounts and retries the request transparently.
