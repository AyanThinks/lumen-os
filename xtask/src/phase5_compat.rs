//! Phase 5 compatibility checks, run inside a booted session: the Windows PE32+ subset (`win`)
//! and the Linux personality (`linux`), each against its corpus.

use crate::phase2::{Report, Session};

pub fn run(s: &mut Session, r: &mut Report, slow: u64) {
    let cases: [(&str, &str, &[&str]); 11] = [
        (
            "win /home/compat/win/hello.exe",
            "Windows PE: hello.exe (WriteFile/GetStdHandle)",
            &["Hello from a Windows PE32+ program"],
        ),
        (
            "win /home/compat/win/args.exe alpha beta",
            "Windows PE: GetCommandLineA",
            &["args: [/home/compat/win/args.exe alpha beta]"],
        ),
        ("win /home/compat/win/heap.exe", "Windows PE: HeapAlloc + sort", &["heap: sorted 2000 values"]),
        (
            "win /home/compat/win/files.exe",
            "Windows PE: CreateFileA/WriteFile/ReadFile on Strata",
            &["files: round trip ok", "GetLastError 2"],
        ),
        ("win /home/compat/win/time.exe", "Windows PE: GetTickCount + Sleep + QPF", &["(ok)", "QPF 1000000"]),
        (
            "win /home/compat/win/missing.exe",
            "Windows PE: an unsupported import is refused, not faked",
            &["unsupported imports: kernel32.dll!GetVersion"],
        ),
        (
            "linux /home/compat/linux/hello",
            "Linux ELF: static glibc hello (puts)",
            &["Hello from a static glibc Linux binary"],
        ),
        (
            "linux /home/compat/linux/args x y",
            "Linux ELF: argv and environment on the initial stack",
            &["args: argc=3 [x] [y] HOME=/home"],
        ),
        (
            "linux /home/compat/linux/malloc",
            "Linux ELF: glibc malloc (brk + mmap) and qsort",
            &["malloc: qsort of 50000 ints ok"],
        ),
        (
            "linux /home/compat/linux/printf",
            "Linux ELF: printf with floats, uname, clock_gettime, TLS errno",
            &["printf: Linux x86_64, pi=3.14159, hex=0xbeef", "year>=2026:yes", "errno(TLS)=0"],
        ),
        (
            "linux /home/compat/linux/unsupported",
            "Linux ELF: unsupported syscalls return ENOSYS (reported)",
            &["unsupported: fork -> Function not implemented"],
        ),
    ];
    for (cmd, name, needles) in cases {
        let o = s.cmd(cmd, slow);
        r.expect(&o, name, needles);
    }
    let ls = s.cmd("cat /home/wintest.txt", slow);
    r.expect(&ls, "the file written by files.exe is visible to the shell", &["written by files.exe"]);
}
