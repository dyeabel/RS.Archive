//! WIM, the images that Windows is installed from.

use std::collections::HashMap;
use std::io::{self, Read, Seek};

use rayon::prelude::*;
use sha1::{Digest, Sha1};

use super::{
    Image, Item, MAX_DEPTH, MAX_ITEMS, Visit, bytes, damaged, join, lz, read_at, u16_at, u32_at,
    u64_at, utf16,
};
use crate::RustyRarError;
use crate::output::windows_time;

type Hash = [u8; 20];

const MAX_METADATA: u64 = 1 << 30;

#[derive(Clone, Copy)]
enum Method {
    Stored,
    Xpress,
    Lzx,
}

/// Where data lies in the file, and how.
#[derive(Clone, Copy)]
struct Resource {
    offset: u64,
    packed: u64,
    size: u64,
    flags: u8,
}

const METADATA: u8 = 2;
const COMPRESSED: u8 = 4;
const SPANNED: u8 = 8;
const SOLID: u8 = 16;

impl Resource {
    fn read(data: &[u8], at: usize) -> Result<Self, RustyRarError> {
        let packed = u64_at(data, at)?;
        Ok(Self {
            packed: packed & 0x00FF_FFFF_FFFF_FFFF,
            flags: (packed >> 56) as u8,
            offset: u64_at(data, at + 8)?,
            size: u64_at(data, at + 16)?,
        })
    }
}

pub struct Wim<R> {
    source: R,
    method: Method,
    chunk: usize,
    items: Vec<Item>,
    /// The content of each item; `None` for folders and empty files.
    hashes: Vec<Option<Hash>>,
    blobs: HashMap<Hash, Resource>,
}

fn unsupported(what: &str) -> RustyRarError {
    RustyRarError::UnsupportedFormat(what.to_owned())
}

impl<R: Read + Seek> Wim<R> {
    pub fn open(mut source: R) -> Result<Self, RustyRarError> {
        let header = read_at(&mut source, 0, 208)?;
        if !header.starts_with(b"MSWIM\0\0\0") {
            return Err(damaged("this is not a WIM file"));
        }
        let flags = u32_at(&header, 16)?;
        let method = match flags {
            f if f & 2 == 0 => Method::Stored,
            f if f & 0x20000 != 0 => Method::Xpress,
            f if f & 0x40000 != 0 => Method::Lzx,
            _ => return Err(unsupported("WIM with LZMS compression, as in ESD files")),
        };
        if u16_at(&header, 42)? > 1 {
            return Err(unsupported("WIM split into parts"));
        }
        let chunk = match u32_at(&header, 20)? as usize {
            0 => 32768,
            // The slots of LZX and the offsets of XPRESS end here.
            size if size.is_power_of_two() && (4096..=1 << 21).contains(&size) => size,
            _ => return Err(damaged("the WIM file has a wrong chunk size")),
        };
        let mut wim = Self {
            source,
            method,
            chunk,
            items: Vec::new(),
            hashes: Vec::new(),
            blobs: HashMap::new(),
        };

        let table = wim.load(Resource::read(&header, 48)?)?;
        let mut images = Vec::new();
        for entry in table.chunks_exact(50) {
            let resource = Resource::read(entry, 0)?;
            if resource.flags & (SOLID | SPANNED) != 0 {
                return Err(unsupported("WIM with solid compression, as in ESD files"));
            }
            if resource.flags & METADATA != 0 {
                images.push(resource);
            } else {
                wim.blobs.insert(entry[30..50].try_into().unwrap(), resource);
            }
        }
        let several = images.len() > 1;
        for (number, image) in images.into_iter().enumerate() {
            let data = wim.load(image)?;
            let mut dir = String::new();
            if several {
                dir = (number + 1).to_string();
                wim.items.push(Item { path: dir.clone(), is_dir: true, ..Default::default() });
                wim.hashes.push(None);
            }
            // Access rights come first; they are not used here.
            let start = (u32_at(&data, 0)? as usize).max(8).next_multiple_of(8);
            let root = u64_at(&data, start + 16)?;
            wim.walk(&data, root, &dir, 0)?;
        }
        Ok(wim)
    }

    fn load(&mut self, resource: Resource) -> Result<Vec<u8>, RustyRarError> {
        if resource.size > MAX_METADATA {
            return Err(damaged("the list of files is too large"));
        }
        let mut data = Vec::new();
        self.content(resource)?.read_to_end(&mut data)?;
        if data.len() as u64 != resource.size {
            return Err(damaged("the list of files is cut short"));
        }
        Ok(data)
    }

    fn walk(&mut self, data: &[u8], at: u64, dir: &str, depth: usize) -> Result<(), RustyRarError> {
        if depth > MAX_DEPTH {
            return Err(damaged("a folder contains itself"));
        }
        let mut at = usize::try_from(at).map_err(|_| damaged("a folder is outside of the list"))?;
        if at == 0 {
            return Ok(()); // an empty folder
        }
        loop {
            let len = u64_at(data, at)?;
            if len < 102 {
                return Ok(());
            }
            let len = usize::try_from(len).map_err(|_| damaged("a file is outside of the list"))?;
            let entry = bytes(data, at, len)?;
            let attributes = u32_at(entry, 8)?;
            let children = u64_at(entry, 16)?;
            let name_len = usize::from(u16_at(entry, 100)?);
            let name = utf16(bytes(entry, 102, name_len)?, u16::from_le_bytes);
            let mut hash: Hash = entry[64..84].try_into().unwrap();
            at += len.next_multiple_of(8);
            // Further streams follow. The content can be the nameless one of them.
            for _ in 0..u16_at(entry, 96)? {
                let len = u64_at(data, at)? as usize;
                let stream = bytes(data, at, len.max(38))?;
                if u16_at(stream, 36)? == 0 && hash == [0; 20] {
                    hash = stream[16..36].try_into().unwrap();
                }
                at += len.max(38).next_multiple_of(8);
            }
            if self.items.len() >= MAX_ITEMS {
                return Err(damaged("the image has too many files"));
            }

            let is_link = attributes & 0x400 != 0;
            let is_dir = attributes & 0x10 != 0 && !is_link;
            let path = join(dir, &name.replace(['/', '\\'], "_"));
            let mut item = Item {
                path: path.clone(),
                is_dir,
                is_link,
                modified: windows_time(u64_at(entry, 56)?),
                ..Default::default()
            };
            let mut content = None;
            if !is_dir && !is_link && hash != [0; 20] {
                let blob = self.blobs.get(&hash);
                let blob = blob.ok_or_else(|| damaged("the content of a file is missing"))?;
                item.size = blob.size;
                item.packed = Some(blob.packed);
                item.method = Some(match self.method {
                    _ if blob.flags & COMPRESSED == 0 => "Store",
                    Method::Stored => "Store",
                    Method::Xpress => "XPRESS",
                    Method::Lzx => "LZX",
                });
                content = Some(hash);
            } else if !is_dir {
                item.packed = Some(0);
            }
            self.items.push(item);
            self.hashes.push(content);
            if is_dir {
                self.walk(data, children, &path, depth + 1)?;
            }
        }
    }

    fn content(&mut self, resource: Resource) -> Result<Content<'_, R>, RustyRarError> {
        let mut content = Content {
            wim: self,
            resource,
            table: Vec::new(),
            next: 0,
            data: Vec::new(),
            at: 0,
        };
        if resource.flags & COMPRESSED != 0 && resource.size > 0 {
            let chunks = resource.size.div_ceil(content.wim.chunk as u64);
            let wide = if resource.size > u64::from(u32::MAX) { 8 } else { 4 };
            let len = (chunks - 1).saturating_mul(wide);
            if len > resource.packed {
                return Err(damaged("a table of chunks is too large"));
            }
            let table = read_at(&mut content.wim.source, resource.offset, len as usize)?;
            let entry = |e: &[u8]| {
                e.iter().rev().fold(0u64, |n, b| n << 8 | u64::from(*b)).saturating_add(len)
            };
            content.table = std::iter::once(len)
                .chain(table.chunks_exact(wide as usize).map(entry))
                .chain([resource.packed])
                .collect();
            if !content.table.is_sorted() {
                return Err(damaged("a table of chunks is wrong"));
            }
        }
        Ok(content)
    }
}

/// Chunks that are unpacked at the same time.
const BATCH: usize = 64;

struct Content<'a, R> {
    wim: &'a mut Wim<R>,
    resource: Resource,
    /// Where each chunk starts in the resource, and where the last one ends. Empty when the data
    /// is stored as it is.
    table: Vec<u64>,
    next: usize,
    data: Vec<u8>,
    at: usize,
}

impl<R: Read + Seek> Content<'_, R> {
    fn fill(&mut self) -> Result<(), RustyRarError> {
        let chunk = self.wim.chunk;
        self.at = 0;
        self.data.clear();
        let done = self.next as u64 * chunk as u64;
        if self.table.is_empty() {
            let len = (self.resource.size - done.min(self.resource.size)).min(chunk as u64);
            self.data = read_at(&mut self.wim.source, self.resource.offset + done, len as usize)?;
            self.next += 1;
            return Ok(());
        }
        let chunks = self.table.len() - 1;
        let end = chunks.min(self.next + BATCH);
        if self.next >= end {
            return Ok(());
        }
        let (from, to) = (self.table[self.next], self.table[end]);
        if to - from > (chunk * BATCH) as u64 {
            return Err(damaged("a packed chunk is larger than its content"));
        }
        let packed = read_at(&mut self.wim.source, self.resource.offset + from, (to - from) as usize)?;
        let method = self.wim.method;
        let size = self.resource.size;
        let unpacked: Vec<Vec<u8>> = (self.next..end)
            .into_par_iter()
            .map(|i| {
                let data = &packed[(self.table[i] - from) as usize..(self.table[i + 1] - from) as usize];
                let size = (size - i as u64 * chunk as u64).min(chunk as u64) as usize;
                match method {
                    // A chunk that does not get smaller is stored.
                    _ if data.len() == size => Ok(data.to_vec()),
                    Method::Stored => Err(damaged("a chunk has a wrong length")),
                    Method::Xpress => lz::xpress(data, size),
                    Method::Lzx => lz::lzx(data, size),
                }
            })
            .collect::<Result<_, _>>()?;
        self.data = unpacked.concat();
        self.next = end;
        Ok(())
    }
}

impl<R: Read + Seek> Read for Content<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.at == self.data.len() {
            self.fill().map_err(|e| match e {
                RustyRarError::Io(e) => e,
                e => io::Error::new(io::ErrorKind::InvalidData, e.to_string()),
            })?;
        }
        let len = buf.len().min(self.data.len() - self.at);
        buf[..len].copy_from_slice(&self.data[self.at..self.at + len]);
        self.at += len;
        Ok(len)
    }
}

/// Reports a wrong checksum in place of the end.
struct Checked<'a, R> {
    inner: Content<'a, R>,
    hasher: Sha1,
    hash: Hash,
}

impl<R: Read + Seek> Read for Checked<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buf)?;
        self.hasher.update(&buf[..read]);
        if read == 0 && !buf.is_empty() && self.hasher.clone().finalize()[..] != self.hash {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "checksum mismatch"));
        }
        Ok(read)
    }
}

impl<R: Read + Seek> Image for Wim<R> {
    fn items(&self) -> &[Item] {
        &self.items
    }

    fn read(&mut self, wanted: &[usize], visit: &mut Visit) -> Result<(), RustyRarError> {
        let mut wanted: Vec<_> = wanted
            .iter()
            .map(|&i| (self.hashes[i].map(|hash| (self.blobs[&hash], hash)), i))
            .collect();
        wanted.sort_by_key(|(blob, _)| blob.map(|(blob, _)| blob.offset));
        for (blob, index) in wanted {
            let item = self.items[index].clone();
            match blob {
                None => visit(index, &item, &mut io::empty())?,
                Some((blob, hash)) => {
                    let inner = self.content(blob)?;
                    visit(index, &item, &mut Checked { inner, hasher: Sha1::new(), hash })?;
                }
            }
        }
        Ok(())
    }
}
