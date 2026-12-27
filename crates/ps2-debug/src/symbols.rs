//! Symbol table for naming addresses in debugger replies.

use std::collections::HashMap;

/// An address-sorted symbol table with name lookup.
#[derive(Default)]
pub struct Syms {
    /// Sorted by address; `(addr, size, name)`, size 0 when unknown.
    list: Vec<(u32, u32, String)>,
    by_name: HashMap<String, u32>,
}

/// How far past a symbol of unknown size an address may be and still be
/// reported as `name+offset`. Beyond this the nearest symbol is more likely
/// a neighbour of unrelated code than the function containing the address.
const UNSIZED_REACH: u32 = 0x1_0000;

impl Syms {
    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    pub fn clear(&mut self) {
        self.list.clear();
        self.by_name.clear();
    }

    pub fn add(&mut self, addr: u32, size: u32, name: &str) {
        self.list.push((addr, size, name.to_string()));
        self.by_name.entry(name.to_string()).or_insert(addr);
    }

    /// Call after a batch of `add`s so lookups can binary-search.
    pub fn finish(&mut self) {
        self.list.sort_by_key(|(a, _, _)| *a);
        self.list.dedup_by(|b, a| a.0 == b.0 && a.2 == b.2);
    }

    pub fn resolve(&self, name: &str) -> Option<u32> {
        self.by_name.get(name).copied()
    }

    /// The symbol containing `addr` and the offset into it.
    pub fn lookup(&self, addr: u32) -> Option<(&str, u32)> {
        let end = self.list.partition_point(|(a, _, _)| *a <= addr);
        // Several symbols can share an address; the last one added wins.
        let (a, size, name) = self.list[..end].last()?;
        let off = addr - a;
        let reach = if *size > 0 { *size } else { UNSIZED_REACH };
        (off < reach || off == 0).then_some((name.as_str(), off))
    }

    /// `name`, or `name+0xoff`.
    pub fn describe(&self, addr: u32) -> Option<String> {
        self.lookup(addr).map(|(n, off)| if off == 0 { n.to_string() } else { format!("{n}+{off:#x}") })
    }

    /// The symbol containing `addr`: name, size (0 if unknown), offset.
    pub fn entry(&self, addr: u32) -> Option<(&str, u32, u32)> {
        let end = self.list.partition_point(|(a, _, _)| *a <= addr);
        let (a, size, name) = self.list[..end].last()?;
        self.lookup(addr).map(|(_, off)| (name.as_str(), *size, off)).filter(|_| addr >= *a)
    }

    /// Add the symbols of an ELF32 little-endian file's symbol table, or of
    /// a text map (`nm`, GNU ld map, or `name address` / `address name`
    /// lines). Returns how many were added.
    pub fn load(&mut self, data: &[u8]) -> Result<usize, String> {
        let before = self.list.len();
        if data.starts_with(b"\x7fELF") {
            self.load_elf(data)?;
        } else {
            let text = std::str::from_utf8(data).map_err(|_| "not an ELF and not text".to_string())?;
            for line in text.lines() {
                if let Some((addr, name)) = parse_map_line(line) {
                    self.add(addr, 0, name);
                }
            }
        }
        self.finish();
        match self.list.len() - before {
            0 => Err("no symbols found".into()),
            n => Ok(n),
        }
    }

    fn load_elf(&mut self, d: &[u8]) -> Result<(), String> {
        let u16at = |o: usize| d.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
        let u32at = |o: usize| d.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        let bad = || "truncated ELF".to_string();
        if d.get(4) != Some(&1) || d.get(5) != Some(&1) {
            return Err("only 32-bit little-endian ELF is supported".into());
        }
        let shoff = u32at(0x20).ok_or_else(bad)? as usize;
        let shentsize = u16at(0x2e).ok_or_else(bad)? as usize;
        let shnum = u16at(0x30).ok_or_else(bad)? as usize;
        let mut found = false;
        for i in 0..shnum {
            let sh = shoff + i * shentsize;
            if u32at(sh + 4).ok_or_else(bad)? != 2 {
                continue; // not SHT_SYMTAB
            }
            found = true;
            let (off, size) = (u32at(sh + 0x10).ok_or_else(bad)? as usize, u32at(sh + 0x14).ok_or_else(bad)? as usize);
            let link = u32at(sh + 0x18).ok_or_else(bad)? as usize;
            let str_sh = shoff + link * shentsize;
            let str_off = u32at(str_sh + 0x10).ok_or_else(bad)? as usize;
            let strtab = d.get(str_off..str_off + u32at(str_sh + 0x14).ok_or_else(bad)? as usize).ok_or_else(bad)?;
            for e in 0..size / 16 {
                let o = off + e * 16;
                let (name, value, sz) = (u32at(o).ok_or_else(bad)?, u32at(o + 4).ok_or_else(bad)?, u32at(o + 8).ok_or_else(bad)?);
                let (info, shndx) = (*d.get(o + 12).ok_or_else(bad)?, u16at(o + 14).ok_or_else(bad)?);
                // Functions, data objects and untyped labels; not sections,
                // files, or undefined imports.
                if shndx == 0 || !matches!(info & 0xf, 0..=2) || name == 0 {
                    continue;
                }
                let raw = strtab.get(name as usize..).ok_or_else(bad)?;
                let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
                if let Ok(n) = std::str::from_utf8(&raw[..end])
                    && !n.is_empty()
                {
                    self.add(value, sz, n);
                }
            }
        }
        if found { Ok(()) } else { Err("ELF has no symbol table (stripped)".into()) }
    }

    /// Entries whose name contains `needle`, in address order.
    pub fn search(&self, needle: &str, max: usize) -> Vec<(u32, u32, &str)> {
        self.list
            .iter()
            .filter(|(_, _, n)| n.contains(needle))
            .take(max)
            .map(|(a, s, n)| (*a, *s, n.as_str()))
            .collect()
    }
}

fn hex_addr(t: &str) -> Option<u32> {
    let h = t.strip_prefix("0x").unwrap_or(t);
    if h.len() < 4 || h.len() > 16 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    // Wider than 32 bits means a sign-extended or 64-bit link address; keep
    // the low word, which is what the console's 32-bit bus sees.
    u64::from_str_radix(h, 16).ok().map(|v| v as u32)
}

fn ident(t: &str) -> bool {
    let first = t.chars().next();
    first.is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '$')
        && t.chars().all(|c| c.is_ascii_alphanumeric() || "_.$@<>:~".contains(c))
}

/// One line of an address/name listing. Address first covers `nm` (with an
/// optional one-letter type), GNU ld maps and `addr name`; name first covers
/// `name addr`.
fn parse_map_line(line: &str) -> Option<(u32, &str)> {
    let toks: Vec<&str> = line.split_whitespace().collect();
    if let Some(addr) = toks.first().and_then(|t| hex_addr(t)) {
        let name = toks[1..].iter().find(|t| t.len() > 1 && ident(t) && hex_addr(t).is_none())?;
        return Some((addr, name));
    }
    let addr = toks.get(1).and_then(|t| hex_addr(t))?;
    let name = toks[0];
    ident(name).then_some((addr, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_formats() {
        let mut s = Syms::default();
        let text = " 0x0000000000100000                main\n00100100 T helper\nfoo 00100200\n.text 0x00100000 0x40 a.o\njunk\n";
        assert_eq!(s.load(text.as_bytes()), Ok(3));
        assert_eq!(s.resolve("helper"), Some(0x100100));
        assert_eq!(s.resolve("foo"), Some(0x100200));
        assert_eq!(s.describe(0x100104).as_deref(), Some("helper+0x4"));
        assert_eq!(s.describe(0x50), None);
    }

    fn elf_with(symbols: &[(&str, u32, u32, u8)]) -> Vec<u8> {
        let mut strtab = vec![0u8];
        let mut symtab = vec![0u8; 16];
        for &(name, value, size, info) in symbols {
            let name_off = strtab.len() as u32;
            strtab.extend_from_slice(name.as_bytes());
            strtab.push(0);
            symtab.extend_from_slice(&name_off.to_le_bytes());
            symtab.extend_from_slice(&value.to_le_bytes());
            symtab.extend_from_slice(&size.to_le_bytes());
            symtab.push(info);
            symtab.push(0);
            symtab.extend_from_slice(&1u16.to_le_bytes());
        }
        let mut f = vec![0u8; 0x34];
        f[..4].copy_from_slice(b"\x7fELF");
        f[4] = 1;
        f[5] = 1;
        let sym_off = f.len() as u32;
        f.extend_from_slice(&symtab);
        let str_off = f.len() as u32;
        f.extend_from_slice(&strtab);
        let shoff = f.len() as u32;
        f.extend_from_slice(&[0u8; 40]);
        let mut sh = |ty: u32, off: u32, size: u32, link: u32| {
            let mut h = [0u8; 40];
            h[4..8].copy_from_slice(&ty.to_le_bytes());
            h[0x10..0x14].copy_from_slice(&off.to_le_bytes());
            h[0x14..0x18].copy_from_slice(&size.to_le_bytes());
            h[0x18..0x1c].copy_from_slice(&link.to_le_bytes());
            f.extend_from_slice(&h);
        };
        sh(2, sym_off, symtab.len() as u32, 2);
        sh(3, str_off, strtab.len() as u32, 0);
        f[0x20..0x24].copy_from_slice(&shoff.to_le_bytes());
        f[0x2e..0x30].copy_from_slice(&40u16.to_le_bytes());
        f[0x30..0x32].copy_from_slice(&3u16.to_le_bytes());
        f
    }

    #[test]
    fn elf_symbol_table_with_sizes() {
        let mut s = Syms::default();
        let elf = elf_with(&[("main", 0x100000, 0x40, 2), ("data", 0x200000, 8, 1), ("file.c", 0, 0, 4)]);
        assert_eq!(s.load(&elf), Ok(2));
        assert_eq!(s.entry(0x10003c), Some(("main", 0x40, 0x3c)));
        // Past the symbol's size it no longer names the address.
        assert_eq!(s.lookup(0x100040), None);
        assert_eq!(s.resolve("data"), Some(0x200000));
    }

    #[test]
    fn stripped_elf_is_an_error() {
        let mut elf = elf_with(&[]);
        elf[0x30] = 0;
        assert!(Syms::default().load(&elf).unwrap_err().contains("no symbol table"));
    }
}
