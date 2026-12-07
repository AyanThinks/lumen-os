# ps2

**Status:** implemented (keyboard and mouse; US layout only)

An i8042 keyboard and mouse driver. The keyboard turns scancode set 1 into key events (US layout, with Shift, Ctrl, Alt, Super and Caps). The mouse reads 3-byte aux-port packets and turns them into pointer events. It holds capabilities for ports 0x60 and 0x64 and ISA IRQs 1 and 12, nothing else.
