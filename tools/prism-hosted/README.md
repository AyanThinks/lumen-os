# prism-hosted

**Status:** implemented (host tool)

Runs the Prism core on the host. `demo` renders the Phase 3 desktop to PNG at any resolution, `anim` writes snap/minimize/restore animation frames, and `bench` measures frame times at 1280×800 and 2560×1440. `cargo xtask prism` runs all three and enforces the 1440p cursor-frame budget.
