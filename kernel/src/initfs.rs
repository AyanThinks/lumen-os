//! The initial filesystem: a USTAR archive loaded and SHA-256-verified by the loader.
//! The kernel only needs to find `/bin/init`; init itself reads the rest through a VMO.

/// Find a regular file in a USTAR archive. Names may be stored with or without a leading "./".
pub fn find<'a>(tar: &'a [u8], path: &str) -> Option<&'a [u8]> {
    let want = path.trim_start_matches('/');
    let mut off = 0usize;
    while off + 512 <= tar.len() {
        let h = &tar[off..off + 512];
        if h.iter().all(|&b| b == 0) {
            return None;
        }
        let field = |r: core::ops::Range<usize>| {
            let f = &h[r];
            let n = f.iter().position(|&b| b == 0).unwrap_or(f.len());
            core::str::from_utf8(&f[..n]).unwrap_or("")
        };
        let size = usize::from_str_radix(field(124..136).trim(), 8).ok()?;
        let (prefix, name) = (field(345..500), field(0..100));
        let typ = h[156];
        let data = off + 512;
        let full_matches = if prefix.is_empty() {
            name.trim_start_matches("./") == want
        } else {
            let p = prefix.trim_start_matches("./");
            want.len() == p.len() + 1 + name.len() && want.starts_with(p) && want.ends_with(name)
        };
        if full_matches && (typ == b'0' || typ == 0) {
            return tar.get(data..data + size);
        }
        off = data + size.div_ceil(512) * 512;
    }
    None
}
