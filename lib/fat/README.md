# lumen-fat

**Status:** implemented (read-only)

FAT12/16/32 reader with VFAT long names and NT lowercase flags, plus MBR and GPT partition discovery. All on-disk values are bounds-checked. Tested against images created by the independent `fatfs` crate. Writing is not supported (the ESP is managed by the installer and updater in later phases).
