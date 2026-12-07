//! A read-only LevelDB reader, enough for Chromium's "Local Storage" database: the write-ahead
//! `.log` and the `.ldb` tables (Snappy-compressed blocks). It returns the newest live value of
//! each key and does not take the database's lock, so it works while the app has it open.

use std::collections::HashMap;
use std::path::Path;

fn varint(buf: &[u8], pos: &mut usize) -> Option<u64> {
    let mut result = 0u64;
    let mut shift = 0;
    loop {
        let b = *buf.get(*pos)?;
        *pos += 1;
        if shift < 64 {
            result |= u64::from(b & 0x7f) << shift;
        }
        shift += 7;
        if b & 0x80 == 0 {
            return Some(result);
        }
    }
}

fn le(buf: &[u8], pos: usize, n: usize) -> Option<usize> {
    let bytes = span(buf, pos, n)?;
    Some(
        bytes
            .iter()
            .rev()
            .fold(0usize, |acc, &b| (acc << 8) | b as usize),
    )
}

/// `n` bytes at `pos`, if the buffer has them (lengths come from files that may be torn).
fn span(buf: &[u8], pos: usize, n: usize) -> Option<&[u8]> {
    buf.get(pos..pos.checked_add(n)?)
}

/// Snappy's raw format (no framing), as LevelDB uses it for blocks.
pub fn snappy_decompress(src: &[u8]) -> Option<Vec<u8>> {
    let mut pos = 0;
    let len = usize::try_from(varint(src, &mut pos)?).ok()?;
    // a copy element is at most 5 bytes for 64 out, so more than that is a broken length
    if len > src.len().saturating_mul(64) {
        return None;
    }
    let mut out: Vec<u8> = Vec::with_capacity(len);
    while pos < src.len() {
        let tag = src[pos];
        pos += 1;
        let kind = tag & 3;
        if kind == 0 {
            let mut n = (tag >> 2) as usize;
            if n >= 60 {
                let bytes = n - 59;
                n = le(src, pos, bytes)?;
                pos += bytes;
            }
            n = n.checked_add(1)?;
            out.extend_from_slice(span(src, pos, n)?);
            pos += n;
            if out.len() > len {
                return None;
            }
            continue;
        }
        let (n, off) = match kind {
            1 => {
                let n = ((tag >> 2) & 7) as usize + 4;
                let off = (((tag >> 5) as usize) << 8) | *src.get(pos)? as usize;
                pos += 1;
                (n, off)
            }
            2 => {
                let off = le(src, pos, 2)?;
                pos += 2;
                ((tag >> 2) as usize + 1, off)
            }
            _ => {
                let off = le(src, pos, 4)?;
                pos += 4;
                ((tag >> 2) as usize + 1, off)
            }
        };
        if off == 0 || off > out.len() || out.len() + n > len {
            return None;
        }
        // The copy may overlap what it writes.
        for _ in 0..n {
            let b = out[out.len() - off];
            out.push(b);
        }
    }
    (out.len() == len).then_some(out)
}

struct Entry {
    seq: u64,
    deleted: bool,
    value: Vec<u8>,
}

fn read_block(file: &[u8], offset: usize, size: usize) -> Option<Vec<u8>> {
    let raw = span(file, offset, size)?;
    match file.get(offset.checked_add(size)?)? {
        1 => snappy_decompress(raw),
        _ => Some(raw.to_vec()),
    }
}

/// Entries of one table block: (key, value) with prefix-compressed keys.
fn block_entries(block: &[u8]) -> Option<Vec<(Vec<u8>, Vec<u8>)>> {
    if block.len() < 4 {
        return None;
    }
    let restarts = le(block, block.len() - 4, 4)?;
    let end = block
        .len()
        .checked_sub(restarts.checked_mul(4)?.checked_add(4)?)?;
    let mut out = Vec::new();
    let mut pos = 0;
    let mut key: Vec<u8> = Vec::new();
    while pos < end {
        let shared = usize::try_from(varint(block, &mut pos)?).ok()?;
        let unshared = usize::try_from(varint(block, &mut pos)?).ok()?;
        let vlen = usize::try_from(varint(block, &mut pos)?).ok()?;
        if shared > key.len() {
            return None;
        }
        key.truncate(shared);
        key.extend_from_slice(span(block, pos, unshared)?);
        pos += unshared;
        out.push((key.clone(), span(block, pos, vlen)?.to_vec()));
        pos += vlen;
    }
    Some(out)
}

fn table_entries(file: &[u8], keep: &dyn Fn(&[u8]) -> bool) -> Option<Vec<(Vec<u8>, Entry)>> {
    let footer = file.get(file.len().checked_sub(48)?..)?;
    let mut pos = 0;
    varint(footer, &mut pos)?; // metaindex
    varint(footer, &mut pos)?;
    let off = varint(footer, &mut pos)? as usize; // index
    let size = varint(footer, &mut pos)? as usize;
    let mut out = Vec::new();
    for (_, handle) in block_entries(&read_block(file, off, size)?)? {
        let mut p = 0;
        let b_off = varint(&handle, &mut p)? as usize;
        let b_size = varint(&handle, &mut p)? as usize;
        for (ikey, value) in block_entries(&read_block(file, b_off, b_size)?)? {
            if ikey.len() < 8 {
                continue;
            }
            let (key, trailer) = ikey.split_at(ikey.len() - 8);
            if !keep(key) {
                continue;
            }
            let t = u64::from_le_bytes(trailer.try_into().ok()?);
            out.push((
                key.to_vec(),
                Entry {
                    seq: t >> 8,
                    deleted: trailer[0] == 0,
                    value,
                },
            ));
        }
    }
    Some(out)
}

fn log_entries(file: &[u8], keep: &dyn Fn(&[u8]) -> bool) -> Vec<(Vec<u8>, Entry)> {
    const BLOCK: usize = 32768;
    let mut records: Vec<Vec<u8>> = Vec::new();
    let mut pending: Vec<u8> = Vec::new();
    let mut pos = 0;
    while pos + 7 <= file.len() {
        let left = BLOCK - pos % BLOCK;
        if left < 7 {
            pos += left;
            continue;
        }
        let len = file[pos + 4] as usize | (file[pos + 5] as usize) << 8;
        let kind = file[pos + 6];
        let data = &file[(pos + 7).min(file.len())..(pos + 7 + len).min(file.len())];
        pos += 7 + len;
        match kind {
            // zero padding to the end of the block
            0 if pos % BLOCK != 0 => pos += BLOCK - pos % BLOCK,
            1 => records.push(data.to_vec()),
            2 => pending = data.to_vec(),
            3 => pending.extend_from_slice(data),
            4 => {
                pending.extend_from_slice(data);
                records.push(std::mem::take(&mut pending));
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for rec in records {
        if rec.len() < 12 {
            continue;
        }
        let mut seq = u64::from_le_bytes(rec[0..8].try_into().unwrap());
        let mut p = 12;
        // A torn last record just ends the batch.
        while p < rec.len() {
            let tag = rec[p];
            p += 1;
            let Some(klen) = varint(&rec, &mut p) else {
                break;
            };
            let Some(key) = usize::try_from(klen).ok().and_then(|n| span(&rec, p, n)) else {
                break;
            };
            p += klen as usize;
            let entry = if tag == 1 {
                let Some(vlen) = varint(&rec, &mut p) else {
                    break;
                };
                let Some(value) = usize::try_from(vlen).ok().and_then(|n| span(&rec, p, n)) else {
                    break;
                };
                p += vlen as usize;
                Entry {
                    seq,
                    deleted: false,
                    value: value.to_vec(),
                }
            } else {
                Entry {
                    seq,
                    deleted: true,
                    value: Vec::new(),
                }
            };
            seq += 1;
            if keep(key) {
                out.push((key.to_vec(), entry));
            }
        }
    }
    out
}

/// Key -> newest value, for the keys `keep` accepts; deleted keys are left out.
pub fn read(dir: &Path, keep: &dyn Fn(&[u8]) -> bool) -> HashMap<Vec<u8>, Vec<u8>> {
    let mut best: HashMap<Vec<u8>, Entry> = HashMap::new();
    let Ok(names) = std::fs::read_dir(dir) else {
        return HashMap::new();
    };
    for name in names.flatten() {
        let path = name.path();
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        if !matches!(ext, "ldb" | "log" | "sst") {
            continue;
        }
        let Ok(file) = std::fs::read(&path) else {
            continue;
        };
        let entries = if ext == "log" {
            log_entries(&file, keep)
        } else {
            table_entries(&file, keep).unwrap_or_default()
        };
        for (k, e) in entries {
            if best.get(&k).is_none_or(|old| e.seq > old.seq) {
                best.insert(k, e);
            }
        }
    }
    best.into_iter()
        .filter(|(_, e)| !e.deleted)
        .map(|(k, e)| (k, e.value))
        .collect()
}

/// Chromium localStorage: key `_<origin>\0\1<name>`, value prefixed with 0 (UTF-16LE) or 1
/// (Latin-1).
pub fn local_storage_item(dir: &Path, origin: &str, name: &str) -> Option<String> {
    let mut key = format!("_{origin}\0\u{1}").into_bytes();
    key.extend(name.chars().map(|c| c as u8));
    let found = read(dir, &|k| k == key.as_slice());
    let v = found.get(&key)?;
    let (kind, rest) = v.split_first()?;
    Some(if *kind == 0 {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        rest.iter().map(|&b| b as char).collect()
    })
}

#[cfg(test)]
#[allow(clippy::type_complexity)]
pub mod tests {
    use super::*;

    pub fn varint_bytes(mut n: usize) -> Vec<u8> {
        let mut b = Vec::new();
        loop {
            let mut x = (n & 0x7f) as u8;
            n >>= 7;
            if n > 0 {
                x |= 0x80;
            }
            b.push(x);
            if n == 0 {
                return b;
            }
        }
    }

    fn lp(buf: &[u8]) -> Vec<u8> {
        let mut v = varint_bytes(buf.len());
        v.extend_from_slice(buf);
        v
    }

    /// A `.log` with WriteBatches; each record fits one 32 KiB block.
    pub fn log_file(batches: &[(u64, Vec<(Vec<u8>, Option<Vec<u8>>)>)]) -> Vec<u8> {
        let mut out = Vec::new();
        for (seq, ops) in batches {
            let mut data = seq.to_le_bytes().to_vec();
            data.extend((ops.len() as u32).to_le_bytes());
            for (k, v) in ops {
                data.push(v.is_some() as u8);
                data.extend(lp(k));
                if let Some(v) = v {
                    data.extend(lp(v));
                }
            }
            let mut h = vec![0u8; 7];
            h[4..6].copy_from_slice(&(data.len() as u16).to_le_bytes());
            h[6] = 1;
            out.extend(h);
            out.extend(data);
        }
        out
    }

    /// A table with one uncompressed data block, an index block and a footer.
    fn table_file(entries: &[(&[u8], u64, Option<&[u8]>)]) -> Vec<u8> {
        fn block(list: &[(Vec<u8>, Vec<u8>)]) -> Vec<u8> {
            let mut b = Vec::new();
            for (k, v) in list {
                b.extend(varint_bytes(0));
                b.extend(varint_bytes(k.len()));
                b.extend(varint_bytes(v.len()));
                b.extend(k);
                b.extend(v);
            }
            b.extend([0, 0, 0, 0, 1, 0, 0, 0]); // one restart at 0
            b.extend([0u8; 5]); // trailer: type 0, crc
            b
        }
        let ikey = |k: &[u8], seq: u64, kind: u64| {
            let mut v = k.to_vec();
            v.extend(((seq << 8) | kind).to_le_bytes());
            v
        };
        let handle = |off: usize, size: usize| {
            let mut v = varint_bytes(off);
            v.extend(varint_bytes(size));
            v
        };
        let data = block(
            &entries
                .iter()
                .map(|(k, s, v)| (ikey(k, *s, v.is_some() as u64), v.unwrap_or(b"").to_vec()))
                .collect::<Vec<_>>(),
        );
        let index = block(&[(ikey(b"\xff", 0, 1), handle(0, data.len() - 5))]);
        let meta = block(&[]);
        let mut footer = handle(data.len() + index.len(), meta.len() - 5);
        footer.extend(handle(data.len(), index.len() - 5));
        footer.resize(40, 0);
        footer.extend(0xdb4775248b80fb57u64.to_le_bytes());
        [data, index, meta, footer].concat()
    }

    pub fn ls_key(name: &str) -> Vec<u8> {
        format!("_https://app.slack.com\0\u{1}{name}").into_bytes()
    }
    pub fn latin1(s: &str) -> Vec<u8> {
        let mut v = vec![1];
        v.extend(s.chars().map(|c| c as u8));
        v
    }
    fn utf16(s: &str) -> Vec<u8> {
        let mut v = vec![0];
        v.extend(s.encode_utf16().flat_map(|u| u.to_le_bytes()));
        v
    }

    #[test]
    fn snappy_literals_and_overlapping_copies() {
        // "abc" literal, copy1 of length 6 at offset 3, "X" literal
        let mut src = varint_bytes(10);
        src.extend([2 << 2]);
        src.extend(b"abc");
        src.extend([((6 - 4) << 2) | 1, 3]);
        src.extend([0]);
        src.extend(b"X");
        assert_eq!(snappy_decompress(&src).unwrap(), b"abcabcabcX");
        assert!(
            snappy_decompress(&[5, 0b0000_0001, 9]).is_none(),
            "an offset before the start"
        );
    }

    #[test]
    fn broken_snappy_is_none_not_a_panic() {
        // a length near u64::MAX, a copy longer than the length, a literal past the end
        let huge = [
            0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01, 0x00,
        ];
        assert_eq!(snappy_decompress(&huge), None);
        assert_eq!(snappy_decompress(&[3, 0x00, b'a', 0x01, 0x01]), None);
        assert_eq!(snappy_decompress(&[3, 0xf0, 0xff, 0xff, 0xff, 0xff]), None);
        assert_eq!(block_entries(&[0xff, 0xff, 0xff, 0x7f]), None);
    }

    #[test]
    fn newest_value_wins_and_deletions_hide_keys() {
        let dir = std::env::temp_dir().join(format!("slack-cli-ldb-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, gone) = (ls_key("a"), ls_key("gone"));
        let old = latin1("old");
        let x = latin1("x");
        std::fs::write(
            dir.join("000005.ldb"),
            table_file(&[(&a, 5, Some(&old)), (&gone, 6, Some(&x))]),
        )
        .unwrap();
        std::fs::write(
            dir.join("000009.log"),
            log_file(&[(
                10,
                vec![(a.clone(), Some(utf16("mới"))), (gone.clone(), None)],
            )]),
        )
        .unwrap();
        let all = read(&dir, &|_| true);
        assert!(!all.contains_key(&gone));
        assert_eq!(
            local_storage_item(&dir, "https://app.slack.com", "a").unwrap(),
            "mới"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
