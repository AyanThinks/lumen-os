# lumen-pe

**Status:** implemented

A PE32+ (x86-64) parser for `winrun`. It reads headers, sections, imports (by name and by ordinal) and DIR64 base relocations, translating RVAs through the section table. It is `no_std + alloc` and **total**: malformed input returns `Err`, never panics. `cargo xtask fuzz` checks that property on mutated images.
