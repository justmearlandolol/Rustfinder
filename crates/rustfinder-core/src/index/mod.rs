//! Custom **mmap inverted index** — the RAM-critical centerpiece of RustFinder.
//!
//! Design goals (from the spec):
//!   * Near-zero resident memory — the bulk (postings) stays in an mmap'd file and is
//!     only faulted in for the terms actually matched by a query.
//!   * No external search engine (tantivy dropped) — the format is ours and tiny.
//!   * Indexed by doc id so random access to metadata is O(1).
//!
//! On-disk layout (all little-endian), written by [`build`], read by [`IndexReader`]:
//!
//! ```text
//! meta.bin      : [magic "RFD1"][version u32][doc_count u32][term_count u32]
//!                 then doc_count × META_REC (44-byte fixed records):
//!                   doc_id u32 | path_off u64 | path_len u32 | size u64
//!                   | mtime_ns i64 | kind u8 | tag_mask u8 | _pad 2 + 6 = 8 bytes
//! paths.bin     : raw UTF-8 path bytes concatenated; meta.path_off indexes here.
//! terms.idx     : term_count × TERM_REC (24-byte fixed records, sorted by term):
//!                   posting_off u64 | posting_count u32 | term_off u64 | term_len u32
//! terms.dat     : raw term strings concatenated; term_off indexes here.
//! postings.bin  : per term (in terms.idx order): count u32
//!                 then count × (doc_id u32 | score u16)  [postings sorted by doc_id]
//! ```
//!
//! The term dictionary is a **fixed-size record array**, so [`IndexReader::search`]
//! binary-searches it directly against the mmap (reading only the 24-byte probe record
//! + the compared term string). No dictionary is ever loaded into RAM → RSS ≈ 0 until
//! postings for matched terms are paged in.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use memmap2::Mmap;
use tracing::{debug, instrument};

use crate::error::Result;
use crate::fs::{DocMeta, Kind};
use crate::tags::TagSet;

pub const MAGIC: &[u8; 4] = b"RFD1";
pub const VERSION: u32 = 1;
pub const HEADER_LEN: usize = 16; // magic(4)+version(4)+doc_count(4)+term_count(4)
pub const META_REC: usize = 44; // see layout above
pub const TERM_REC: usize = 24; // see layout above

/// Statistics returned after a build.
#[derive(Debug, Clone, Copy)]
pub struct IndexStats {
    pub docs: usize,
    pub terms: usize,
    pub postings_bytes: usize,
}

/// A single matched document returned from a search.
#[derive(Debug, Clone)]
pub struct SearchHit {
    pub doc_id: u32,
    pub score: u32,
    pub meta: DocMeta,
}

// ── low-level little-endian readers over a byte slice ──────────────────────────
#[inline]
fn rd_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(b[off..off + 4].try_into().unwrap())
}
#[inline]
fn rd_u64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(b[off..off + 8].try_into().unwrap())
}
#[inline]
fn rd_i64(b: &[u8], off: usize) -> i64 {
    i64::from_le_bytes(b[off..off + 8].try_into().unwrap())
}

/// Build an inverted index by walking `root` and writing the segment files into `out`.
#[instrument(skip(root), fields(root = %root.display()))]
pub fn build(root: &Path, out: &Path) -> Result<IndexStats> {
    std::fs::create_dir_all(out).map_err(|e| crate::error::Error::io(out, e))?;

    // 1. Collect documents (iterative DFS to avoid stack overflow on deep trees).
    let mut docs: Vec<DocMeta> = Vec::new();
    let mut stack: Vec<PathBuf> = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            match DocMeta::for_path(&path) {
                Ok(meta) => {
                    // Descend into directories (skip symlinks to avoid loops).
                    if meta.kind == Kind::Directory && !path.is_symlink() {
                        stack.push(path);
                    }
                    docs.push(meta);
                }
                Err(_) => continue,
            }
        }
    }
    debug!(docs = docs.len(), "collected documents");

    // 2. Tokenize → in-RAM postings map. (Build-time memory only; the served index is
    //    mmap'd. Bounding build-time memory via streaming is a future enhancement.)
    let mut postings: HashMap<String, Vec<(u32, u16)>> = HashMap::new();
    for (doc_id, meta) in docs.iter().enumerate() {
        let doc_id = doc_id as u32;
        // Own name: full string + alphanumeric words (highest weight).
        push_token(&mut postings, &meta.name.to_lowercase(), doc_id, 3);
        for word in meta.name.to_lowercase().split(|c: char| !c.is_alphanumeric()) {
            if !word.is_empty() {
                push_token(&mut postings, word, doc_id, 3);
            }
        }
        // Parent-folder names (relative to the indexed root) at lower weight, so a
        // query like `rs sub` finds files inside `sub/` — like Finder path search.
        if let Ok(rel) = meta.path.strip_prefix(root) {
            for anc in rel.ancestors().skip(1) {
                if let Some(fname) = anc.file_name() {
                    let dir_name = fname.to_string_lossy().to_lowercase();
                    push_token(&mut postings, &dir_name, doc_id, 1);
                    for word in dir_name.split(|c: char| !c.is_alphanumeric()) {
                        if !word.is_empty() {
                            push_token(&mut postings, word, doc_id, 1);
                        }
                    }
                }
            }
        }
        push_token(&mut postings, meta.kind.token(), doc_id, 1);
        for c in meta.tags.iter() {
            push_token(&mut postings, format!("tag:{}", c.label().to_lowercase()), doc_id, 1);
        }
        for bucket in crate::date::buckets_from_ns(meta.mtime_ns) {
            push_token(&mut postings, &bucket, doc_id, 0);
        }
    }

    // 3. Sort terms, write postings + term dictionary.
    let mut terms: Vec<String> = postings.keys().cloned().collect();
    terms.sort();

    let mut postings_buf: Vec<u8> = Vec::new();
    let mut terms_idx_buf: Vec<u8> = Vec::new();
    let mut terms_dat_buf: Vec<u8> = Vec::new();
    for term in &terms {
        let list = &postings[term];
        let posting_off = postings_buf.len() as u64;
        let posting_count = list.len() as u32;
        postings_buf.extend_from_slice(&posting_count.to_le_bytes());
        for (doc_id, score) in list {
            postings_buf.extend_from_slice(&doc_id.to_le_bytes());
            postings_buf.extend_from_slice(&score.to_le_bytes());
        }
        let term_off = terms_dat_buf.len() as u64;
        let term_len = term.len() as u32;
        terms_dat_buf.extend_from_slice(term.as_bytes());
        terms_idx_buf.extend_from_slice(&posting_off.to_le_bytes());
        terms_idx_buf.extend_from_slice(&posting_count.to_le_bytes());
        terms_idx_buf.extend_from_slice(&term_off.to_le_bytes());
        terms_idx_buf.extend_from_slice(&term_len.to_le_bytes());
    }

    // 4. meta.bin (header + fixed records) and paths.bin.
    let mut meta_file: Vec<u8> = Vec::with_capacity(HEADER_LEN + docs.len() * META_REC);
    meta_file.extend_from_slice(MAGIC);
    meta_file.extend_from_slice(&VERSION.to_le_bytes());
    meta_file.extend_from_slice(&(docs.len() as u32).to_le_bytes());
    meta_file.extend_from_slice(&(terms.len() as u32).to_le_bytes());

    let mut paths_file: Vec<u8> = Vec::new();
    for (doc_id, meta) in docs.iter().enumerate() {
        let rec_start = meta_file.len();
        let path_off = paths_file.len() as u64;
        paths_file.extend_from_slice(meta.path.to_string_lossy().as_bytes());
        let path_len = (paths_file.len() - path_off as usize) as u32;
        meta_file.extend_from_slice(&(doc_id as u32).to_le_bytes());
        meta_file.extend_from_slice(&path_off.to_le_bytes());
        meta_file.extend_from_slice(&path_len.to_le_bytes());
        meta_file.extend_from_slice(&meta.size.to_le_bytes());
        meta_file.extend_from_slice(&meta.mtime_ns.to_le_bytes());
        meta_file.push(meta.kind.code());
        meta_file.push(meta.tags.mask());
        meta_file.extend_from_slice(&[0u8, 0u8]); // pad (16-byte header is NOT record-aligned)
        // Pad relative to this record's start so records are exactly META_REC bytes.
        while meta_file.len() - rec_start < META_REC {
            meta_file.push(0);
        }
    }

    // 5. Write everything.
    write_file_at(out.join("meta.bin"), &meta_file)?;
    write_file_at(out.join("paths.bin"), &paths_file)?;
    write_file_at(out.join("terms.idx"), &terms_idx_buf)?;
    write_file_at(out.join("terms.dat"), &terms_dat_buf)?;
    write_file_at(out.join("postings.bin"), &postings_buf)?;

    Ok(IndexStats {
        docs: docs.len(),
        terms: terms.len(),
        postings_bytes: postings_buf.len(),
    })
}

#[inline]
fn push_token(map: &mut HashMap<String, Vec<(u32, u16)>>, token: &str, doc_id: u32, score: u16) {
    let list = map.entry(token.to_string()).or_default();
    // Docs are tokenized in increasing doc_id order, so a duplicate for this doc can
    // only be the last entry: merge scores instead of creating a duplicate posting
    // (posting lists must stay strictly doc_id-sorted for the merge intersection).
    if let Some(last) = list.last_mut() {
        if last.0 == doc_id {
            last.1 = last.1.max(score);
            return;
        }
    }
    list.push((doc_id, score));
}

fn write_file_at(path: PathBuf, data: &[u8]) -> Result<()> {
    // memmap2 cannot mmap a zero-length file; a single placeholder byte keeps an
    // empty index openable (all counts are zero, so it is never read as data).
    let placeholder: &[u8] = &[0u8];
    let data = if data.is_empty() { placeholder } else { data };
    std::fs::write(&path, data).map_err(|e| crate::error::Error::io(path, e))
}

// ── Reader ─────────────────────────────────────────────────────────────────────

/// A read-only handle over a built index. Cheap to construct; holds mmap handles
/// only (the OS pages contents on demand).
pub struct IndexReader {
    meta: Mmap,
    paths: Mmap,
    terms_idx: Mmap,
    terms_dat: Mmap,
    postings: Mmap,
    doc_count: u32,
    term_count: u32,
}

impl IndexReader {
    pub fn open(dir: &Path) -> Result<Self> {
        let map = |name: &str| -> Result<Mmap> {
            let p = dir.join(name);
            let f = std::fs::File::open(&p).map_err(|e| crate::error::Error::io(p.clone(), e))?;
            unsafe { Mmap::map(&f) }.map_err(|e| crate::error::Error::Mmap(format!("{}: {e}", p.display())))
        };
        let meta = map("meta.bin")?;
        if meta.len() < HEADER_LEN || &meta[0..4] != MAGIC {
            return Err(crate::error::Error::Corrupt {
                offset: 0,
                reason: "bad magic or truncated header".into(),
            });
        }
        let doc_count = rd_u32(&meta, 8);
        let term_count = rd_u32(&meta, 12);
        // Sanity-check record arrays fit in the mmap (guards against torn writes).
        let corrupt = |reason: &str| crate::error::Error::Corrupt {
            offset: 0,
            reason: reason.to_string(),
        };
        let want_meta = (doc_count as usize)
            .checked_mul(META_REC)
            .and_then(|n| n.checked_add(HEADER_LEN))
            .ok_or_else(|| corrupt("meta size overflow"))?;
        if meta.len() < want_meta {
            return Err(corrupt("meta.bin truncated"));
        }
        let terms_idx = map("terms.idx")?;
        let want_terms = (term_count as usize)
            .checked_mul(TERM_REC)
            .ok_or_else(|| corrupt("terms size overflow"))?;
        if terms_idx.len() < want_terms {
            return Err(corrupt("terms.idx truncated"));
        }
        Ok(IndexReader {
            meta,
            paths: map("paths.bin")?,
            terms_idx,
            terms_dat: map("terms.dat")?,
            postings: map("postings.bin")?,
            doc_count,
            term_count,
        })
    }

    pub fn doc_count(&self) -> u32 {
        self.doc_count
    }
    pub fn term_count(&self) -> u32 {
        self.term_count
    }

    /// Resolve a single term to its posting list via binary search over the fixed
    /// record dictionary. Returns `(doc_id, score)` pairs sorted by doc_id.
    fn lookup_term(&self, term: &str) -> Option<Vec<(u32, u16)>> {
        let n = self.term_count as usize;
        let mut lo = 0usize;
        let mut hi = n;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let rec = mid * TERM_REC;
            let term_off = rd_u64(&self.terms_idx, rec + 8) as usize;
            let term_len = rd_u32(&self.terms_idx, rec + 16) as usize;
            let candidate = &self.terms_dat[term_off..term_off + term_len];
            match candidate.cmp(term.as_bytes()) {
                std::cmp::Ordering::Equal => {
                    let posting_off = rd_u64(&self.terms_idx, rec) as usize;
                    let posting_count = rd_u32(&self.terms_idx, rec + 4) as usize;
                    return Some(self.read_postings(posting_off, posting_count));
                }
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
            }
        }
        None
    }

    fn read_postings(&self, off: usize, count: usize) -> Vec<(u32, u16)> {
        let mut out = Vec::with_capacity(count);
        let mut p = off + 4; // skip the leading count u32
        for _ in 0..count {
            let doc_id = rd_u32(&self.postings, p);
            let score = u16::from_le_bytes([self.postings[p + 4], self.postings[p + 5]]);
            out.push((doc_id, score));
            p += 6;
        }
        out
    }

    /// Read the metadata for a doc id (O(1) into the fixed meta array).
    pub fn meta(&self, doc_id: u32) -> Result<DocMeta> {
        if doc_id >= self.doc_count {
            return Err(crate::error::Error::Corrupt {
                offset: doc_id as u64,
                reason: "doc_id out of range".into(),
            });
        }
        let base = HEADER_LEN + doc_id as usize * META_REC;
        let _ = rd_u32(&self.meta, base); // doc_id field (matches index position)
        let path_off = rd_u64(&self.meta, base + 4) as usize;
        let path_len = rd_u32(&self.meta, base + 12) as usize;
        let size = rd_u64(&self.meta, base + 16);
        let mtime_ns = rd_i64(&self.meta, base + 24);
        let kind = Kind::from_code(self.meta[base + 32]);
        let tag_mask = self.meta[base + 33];
        let path_str = String::from_utf8_lossy(&self.paths[path_off..path_off + path_len]);
        let path = PathBuf::from(path_str.into_owned());
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        Ok(DocMeta {
            path,
            name,
            size,
            mtime_ns,
            kind,
            tags: TagSet::from_mask(tag_mask),
        })
    }

    /// Boolean-AND search across the given terms; ranks by summed score then recency.
    #[instrument(skip(self), fields(terms = terms.len()))]
    pub fn search(&self, terms: &[String], limit: usize) -> Result<Vec<SearchHit>> {
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        // Resolve each term to its (sorted-by-doc_id) posting list.
        let mut lists: Vec<Vec<(u32, u16)>> = Vec::with_capacity(terms.len());
        for t in terms {
            match self.lookup_term(t) {
                Some(l) => lists.push(l),
                // A missing term under AND semantics yields no hits.
                None => return Ok(Vec::new()),
            }
        }
        // Intersect all lists (merge of sorted lists), summing scores on matches.
        let mut acc: Vec<(u32, u32)> = lists
            .first()
            .unwrap()
            .iter()
            .map(|(d, s)| (*d, *s as u32))
            .collect();
        for list in &lists[1..] {
            acc = intersect(&acc, list);
            if acc.is_empty() {
                return Ok(Vec::new());
            }
        }
        acc.sort_by(|a, b| {
            b.1.cmp(&a.1).then_with(|| {
                let ma = self.meta(a.0).map(|m| m.mtime_ns).unwrap_or(0);
                let mb = self.meta(b.0).map(|m| m.mtime_ns).unwrap_or(0);
                mb.cmp(&ma)
            })
        });
        let mut hits = Vec::with_capacity(limit.min(acc.len()));
        for (doc_id, score) in acc.into_iter().take(limit) {
            hits.push(SearchHit {
                doc_id,
                score,
                meta: self.meta(doc_id)?,
            });
        }
        Ok(hits)
    }
}

/// Merge two doc_id-sorted lists, returning matched doc_ids with summed scores.
fn intersect(a: &[(u32, u32)], b: &[(u32, u16)]) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        match a[i].0.cmp(&b[j].0) {
            std::cmp::Ordering::Equal => {
                out.push((a[i].0, a[i].1 + b[j].1 as u32));
                i += 1;
                j += 1;
            }
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn scaffold(dir: &Path) {
        for name in ["alpha.txt", "Beta.md", "gamma.rs", "delta.png", "report.pdf"] {
            fs::write(dir.join(name), b"x").unwrap();
        }
        fs::create_dir(dir.join("sub")).unwrap();
        fs::write(dir.join("sub/epsilon.rs"), b"x").unwrap();
    }

    #[test]
    fn build_and_search_basic() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        fs::create_dir(&root).unwrap();
        scaffold(&root);

        let idx_dir = tmp.path().join("index");
        let stats = build(&root, &idx_dir).unwrap();
        assert_eq!(stats.docs, 7);
        assert!(stats.terms > 0);

        let reader = IndexReader::open(&idx_dir).unwrap();
        // 5 files + sub/ + sub/epsilon.rs
        assert_eq!(reader.doc_count(), 7);

        // Token "alpha" should match exactly alpha.txt.
        let hits = reader.search(&["alpha".to_string()], 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].meta.name.contains("alpha"));

        // "rs" matches both gamma.rs and sub/epsilon.rs.
        let hits = reader.search(&["rs".to_string()], 10).unwrap();
        assert_eq!(hits.len(), 2);

        // AND of "rs" + "sub" (the directory name "sub" tokens) narrows to epsilon.
        let hits = reader.search(&["rs".to_string(), "sub".to_string()], 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].meta.path.to_string_lossy().contains("epsilon"));

        // kind:image matches the .png.
        let hits = reader.search(&["kind:image".to_string()], 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].meta.name.contains("delta"));
    }

    #[test]
    fn meta_lookup_paths_correct() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("deep file.txt"), b"x").unwrap();
        let idx_dir = tmp.path().join("index");
        build(&root, &idx_dir).unwrap();
        let reader = IndexReader::open(&idx_dir).unwrap();
        let hits = reader.search(&["deep".to_string()], 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].meta.path.to_string_lossy().ends_with("deep file.txt"));
    }

    #[test]
    fn empty_root_roundtrips() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        fs::create_dir(&root).unwrap();
        let idx_dir = tmp.path().join("index");
        let stats = build(&root, &idx_dir).unwrap();
        assert_eq!(stats.docs, 0);
        let reader = IndexReader::open(&idx_dir).unwrap();
        assert_eq!(reader.doc_count(), 0);
        assert!(reader.search(&["anything".to_string()], 10).unwrap().is_empty());
    }

    #[test]
    fn many_docs_meta_alignment() {
        // Exercises the fixed-stride meta array across many records (padding bug
        // would shift every record after the first).
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        fs::create_dir(&root).unwrap();
        for i in 0..50 {
            fs::write(root.join(format!("file{:03}.txt", i)), b"x").unwrap();
        }
        let idx_dir = tmp.path().join("index");
        build(&root, &idx_dir).unwrap();
        let reader = IndexReader::open(&idx_dir).unwrap();
        assert_eq!(reader.doc_count(), 50);
        for doc_id in 0..50 {
            let meta = reader.meta(doc_id).unwrap();
            assert_eq!(meta.size, 1, "doc {doc_id} size misaligned");
            assert!(meta.path.to_string_lossy().contains("file"), "doc {doc_id} path misaligned: {:?}", meta.path);
        }
        let hits = reader.search(&["file042".to_string()], 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].meta.name.contains("file042"));
    }
}
