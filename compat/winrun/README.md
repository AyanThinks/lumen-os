# winrun: Win32 console subset

**Status:** partial

`winrun` runs **unmodified PE32+ console executables** (the same `.exe` files run on Windows). It is a user-space loader:
1. It reads the PE from the file server.
2. It maps each section into its own VMO at the image base, filled through a writable staging view, then mapped RX or RW (the kernel enforces W^X).
3. It applies base relocations when the preferred base is taken.
4. It resolves imports against built-in `kernel32.dll` shims, using the Win64 calling convention (`extern "win64"`).

**Implemented imports** (kernel32), grouped by area:
- console and process: `GetStdHandle`, `WriteFile`, `WriteConsoleA`, `ExitProcess`, `GetCommandLineA`
- heap: `GetProcessHeap`, `HeapAlloc`, `HeapFree`, `HeapReAlloc`
- virtual memory: `VirtualAlloc`, `VirtualFree` (W^X: executable+writable requests fail)
- files, through the Lumen file server: `CreateFileA`, `ReadFile`, `GetFileSize`, `CloseHandle`
- time: `GetTickCount`, `GetTickCount64`, `QueryPerformanceCounter`, `QueryPerformanceFrequency`, `GetSystemTimeAsFileTime`, `Sleep`
- errors and strings: `GetLastError`, `SetLastError`, `lstrlenA`

A program that imports anything else is **refused at load time**, and the missing imports are listed. Nothing is silently faked.

**This is not Wine.** There's no GUI (user32/gdi32), no threads, no SEH or exceptions, no TLS callbacks, no DLL loading, no msvcrt, and no registry. The realistic path to broad Windows compatibility remains Wine on the Linux personality (ADR-009).

Test corpus: `tests/compat/win/*.c`, built by `cargo xtask` with clang (`x86_64-pc-windows-msvc`, freestanding) and lld-link against a `kernel32.def` import library.
