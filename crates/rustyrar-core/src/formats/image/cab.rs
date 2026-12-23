//! Windows cabinets, alone or in sets where files go on in the next one.

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use flate2::{Decompress, FlushDecompress};
use lzxd::{Lzxd, WindowSize};

use super::{Image, Item, Visit, bytes, damaged, read_at, u16_at, u32_at};
use crate::RustyRarError;
use crate::names::{NameEncoding, decode_names};
use crate::output::dos_time;

pub trait Source: Read + Seek {}
impl<T: Read + Seek> Source for T {}

struct Cabinet {
    source: Box<dyn Source>,
    /// Bytes that some programs keep in front of each block.
    reserved: usize,
}

struct Folder {
    method: u16,
    /// Runs of blocks: the cabinet, where they start, and how many there are.
    runs: Vec<(usize, u64, u16)>,
}

pub struct CabSet {
    cabinets: Vec<Cabinet>,
    folders: Vec<Folder>,
    pub items: Vec<Item>,
    /// The folder of each item, and where it starts in the folder.
    places: Vec<(usize, u32)>,
}

/// The head of a cabinet.
struct Head {
    source: Box<dyn Source>,
    data: Vec<u8>,
    files_at: u64,
    folder_reserved: usize,
    data_reserved: usize,
    folders_at: usize,
    previous: Option<String>,
    next: Option<String>,
}

const IN_PREVIOUS: u16 = 0xFFFD;
const IN_NEXT: u16 = 0xFFFE;
const IN_BOTH: u16 = 0xFFFF;

impl Head {
    fn read(mut source: Box<dyn Source>) -> Result<Self, RustyRarError> {
        // The names of the neighbours are at most 256 bytes long, reserved space 60000.
        let mut data = Vec::new();
        source.seek(SeekFrom::Start(0))?;
        source.by_ref().take(64 * 1024).read_to_end(&mut data)?;
        if !data.starts_with(b"MSCF") {
            return Err(damaged("this is not a cabinet"));
        }
        let flags = u16_at(&data, 30)?;
        let mut at = 36;
        let (mut folder_reserved, mut data_reserved) = (0, 0);
        if flags & 4 != 0 {
            let sizes = bytes(&data, at, 4)?;
            folder_reserved = usize::from(sizes[2]);
            data_reserved = usize::from(sizes[3]);
            at += 4 + usize::from(u16_at(&data, at)?);
        }
        let mut neighbour = |present: bool| -> Result<Option<String>, RustyRarError> {
            if !present {
                return Ok(None);
            }
            let name = text(&data, &mut at)?;
            text(&data, &mut at)?; // the label of its disk
            Ok(Some(String::from_utf8_lossy(name).into_owned()))
        };
        let previous = neighbour(flags & 1 != 0)?;
        let next = neighbour(flags & 2 != 0)?;
        Ok(Self {
            files_at: u32_at(&data, 16)?.into(),
            folders_at: at,
            source,
            data,
            folder_reserved,
            data_reserved,
            previous,
            next,
        })
    }
}

/// A string that ends with a zero.
fn text<'a>(data: &'a [u8], at: &mut usize) -> Result<&'a [u8], RustyRarError> {
    let rest = data.get(*at..).unwrap_or_default();
    let len = rest.iter().position(|b| *b == 0).ok_or_else(|| damaged("a name has no end"))?;
    *at += len + 1;
    Ok(&rest[..len])
}

impl CabSet {
    /// Open the set that the cabinet belongs to; `find` opens its other members by their names.
    pub fn open(
        first: Box<dyn Source>,
        find: &mut dyn FnMut(&str) -> Result<Box<dyn Source>, RustyRarError>,
    ) -> Result<Self, RustyRarError> {
        let mut heads = VecDeque::from([Head::read(first)?]);
        let too_many = || damaged("a set of cabinets has no end");
        while let Some(name) = heads[0].previous.clone() {
            heads.push_front(Head::read(find(&name)?)?);
            if heads.len() > 1000 {
                return Err(too_many());
            }
        }
        while let Some(name) = heads[heads.len() - 1].next.clone() {
            heads.push_back(Head::read(find(&name)?)?);
            if heads.len() > 1000 {
                return Err(too_many());
            }
        }

        let mut set = Self {
            cabinets: Vec::new(),
            folders: Vec::new(),
            items: Vec::new(),
            places: Vec::new(),
        };
        let mut names = Vec::new();
        for head in heads {
            set.add(head, &mut names)?;
        }
        let raw: Vec<(&[u8], bool)> = names.iter().map(|(n, utf8)| (&n[..], *utf8)).collect();
        for (item, name) in set.items.iter_mut().zip(decode_names(&raw, NameEncoding::Auto)) {
            item.path = name.replace('\\', "/").trim_start_matches('/').to_owned();
        }
        Ok(set)
    }

    fn add(&mut self, mut head: Head, names: &mut Vec<(Vec<u8>, bool)>) -> Result<(), RustyRarError> {
        let cabinet = self.cabinets.len();
        let folder_count = usize::from(u16_at(&head.data, 26)?);
        let file_count = usize::from(u16_at(&head.data, 28)?);
        let end = head.source.seek(SeekFrom::End(0))?;
        // Names have at most 256 bytes, with 16 bytes of numbers in front.
        let len = (end.saturating_sub(head.files_at)).min(file_count as u64 * 273) as usize;
        let files = read_at(&mut head.source, head.files_at.min(end), len)?;
        let folder_len = 8 + head.folder_reserved;
        let list = read_at(&mut head.source, head.folders_at as u64, folder_count * folder_len)?;

        // The first folder can be the rest of the last one of the cabinet before.
        let continued = {
            let mut at = 0;
            let mut found = false;
            for _ in 0..file_count {
                found |= matches!(u16_at(&files, at + 8)?, IN_PREVIOUS | IN_BOTH);
                at += 16;
                text(&files, &mut at)?;
            }
            found
        };
        let mut base = self.folders.len();
        if continued {
            base = base.checked_sub(1).ok_or_else(|| damaged("a cabinet before this one is missing"))?;
        }
        for (i, f) in list.chunks_exact(folder_len).enumerate() {
            let run = (cabinet, u64::from(u32_at(f, 0)?), u16_at(f, 4)?);
            if continued && i == 0 {
                self.folders[base].runs.push(run);
            } else {
                self.folders.push(Folder { method: u16_at(f, 6)?, runs: vec![run] });
            }
        }

        let mut at = 0;
        for _ in 0..file_count {
            let f = bytes(&files, at, 16)?;
            at += 16;
            let name = text(&files, &mut at)?;
            let folder = match u16_at(f, 8)? {
                IN_PREVIOUS | IN_BOTH => continue, // listed there already
                IN_NEXT => self.folders.len().wrapping_sub(1),
                number => base + usize::from(number),
            };
            let method = self.folders.get(folder).ok_or_else(|| damaged("a file has no folder"))?.method;
            let date = u32::from(u16_at(f, 10)?) << 16 | u32::from(u16_at(f, 12)?);
            self.items.push(Item {
                size: u32_at(f, 0)?.into(),
                modified: dos_time(date),
                method: Some(match method & 15 {
                    0 => "Store",
                    1 => "MSZIP",
                    2 => "Quantum",
                    _ => "LZX",
                }),
                ..Default::default()
            });
            self.places.push((folder, u32_at(f, 4)?));
            names.push((name.to_vec(), u16_at(f, 14)? & 0x80 != 0));
        }
        self.cabinets.push(Cabinet { source: head.source, reserved: head.data_reserved });
        Ok(())
    }

    pub fn read(&mut self, wanted: &[usize], visit: &mut Visit) -> Result<(), RustyRarError> {
        let mut wanted = wanted.to_vec();
        wanted.sort_by_key(|&i| self.places[i]);
        let mut open: Option<(usize, Blocks)> = None;
        for index in wanted {
            let (folder, start) = self.places[index];
            let start = u64::from(start);
            // Files that overlap need their folder from its start again.
            let mut blocks = match open.take() {
                Some((number, blocks)) if number == folder && blocks.position <= start => blocks,
                _ => Blocks::new(self.folders[folder].method)?,
            };
            let mut reader = FolderReader {
                cabinets: &mut self.cabinets,
                folder: &self.folders[folder],
                blocks: &mut blocks,
            };
            let skip = start - reader.blocks.position;
            if io::copy(&mut reader.by_ref().take(skip), &mut io::sink())? != skip {
                return Err(damaged("a cabinet is cut short"));
            }
            let item = &self.items[index];
            visit(index, item, &mut reader.take(item.size))?;
            open = Some((folder, blocks));
        }
        Ok(())
    }
}

enum Decoder {
    Stored,
    /// With the last 32 KB, which the next block may refer to.
    MsZip(Box<Decompress>, Vec<u8>),
    Lzx(Box<Lzxd>),
}

/// How far a folder is unpacked.
struct Blocks {
    decoder: Decoder,
    run: usize,
    block: u16,
    /// Where the next block of the run starts.
    offset: Option<u64>,
    data: Vec<u8>,
    at: usize,
    position: u64,
}

impl Blocks {
    fn new(method: u16) -> Result<Self, RustyRarError> {
        let decoder = match method & 15 {
            0 => Decoder::Stored,
            1 => Decoder::MsZip(Box::new(Decompress::new(false)), Vec::new()),
            3 => Decoder::Lzx(Box::new(Lzxd::new(match method >> 8 & 31 {
                15 => WindowSize::KB32,
                16 => WindowSize::KB64,
                17 => WindowSize::KB128,
                18 => WindowSize::KB256,
                19 => WindowSize::KB512,
                20 => WindowSize::MB1,
                21 => WindowSize::MB2,
                _ => return Err(damaged("a cabinet has a wrong window size")),
            }))),
            _ => {
                return Err(RustyRarError::UnsupportedFormat(
                    "cabinet with Quantum compression".to_owned(),
                ));
            }
        };
        Ok(Self {
            decoder,
            run: 0,
            block: 0,
            offset: None,
            data: Vec::new(),
            at: 0,
            position: 0,
        })
    }

    /// Unpack the next block; `false` at the end of the folder.
    fn next(&mut self, cabinets: &mut [Cabinet], folder: &Folder) -> Result<bool, RustyRarError> {
        let mut packed: Vec<u8> = Vec::new();
        let size = loop {
            let Some(&(cabinet, start, count)) = folder.runs.get(self.run) else {
                if packed.is_empty() {
                    return Ok(false);
                }
                return Err(damaged("a cabinet is cut short"));
            };
            if self.block == count {
                self.run += 1;
                self.block = 0;
                self.offset = None;
                continue;
            }
            let cabinet = &mut cabinets[cabinet];
            let at = self.offset.unwrap_or(start);
            let head = read_at(&mut cabinet.source, at, 8 + cabinet.reserved)?;
            let len = usize::from(u16_at(&head, 4)?);
            let data = read_at(&mut cabinet.source, at + head.len() as u64, len)?;
            let sum = u32_at(&head, 0)?;
            if sum != 0 && cabinet.reserved == 0 && sum != checksum(&data) ^ checksum(&head[4..8]) {
                return Err(damaged("checksum mismatch in a cabinet"));
            }
            self.offset = Some(at + (head.len() + len) as u64);
            self.block += 1;
            packed.extend_from_slice(&data);
            // A block without a size goes on in the next cabinet.
            match usize::from(u16_at(&head, 6)?) {
                0 if self.run + 1 < folder.runs.len() => {}
                size => break size,
            }
        };
        if size > 0x8000 {
            return Err(damaged("a block of a cabinet is too large"));
        }
        self.at = 0;
        self.data = match &mut self.decoder {
            Decoder::Stored => packed,
            Decoder::MsZip(inflate, window) => {
                let data = packed.strip_prefix(b"CK").ok_or_else(|| damaged("a block has no mark"))?;
                inflate_block(inflate, window, data, size)?
            }
            Decoder::Lzx(lzx) => lzx
                .decompress_next(&packed, size)
                .map_err(|e| RustyRarError::Corrupted(e.to_string()))?
                .to_vec(),
        };
        if self.data.len() != size {
            return Err(damaged("a block of a cabinet has a wrong length"));
        }
        Ok(true)
    }
}

/// Every block is a stream of its own, but refers to the data before it.
fn inflate_block(
    inflate: &mut Decompress,
    window: &mut Vec<u8>,
    data: &[u8],
    size: usize,
) -> Result<Vec<u8>, RustyRarError> {
    const WINDOW: usize = 0x8000;
    let failed = |e: flate2::DecompressError| RustyRarError::Corrupted(e.to_string());
    inflate.reset(false);
    if !window.is_empty() {
        // As a stored block, which leaves it in the window of the decoder.
        let len = window.len() as u16;
        let mut stored = vec![0];
        stored.extend_from_slice(&len.to_le_bytes());
        stored.extend_from_slice(&(!len).to_le_bytes());
        stored.extend_from_slice(window);
        let mut out = Vec::with_capacity(window.len());
        inflate.decompress_vec(&stored, &mut out, FlushDecompress::Sync).map_err(failed)?;
    }
    let mut out = Vec::with_capacity(size);
    inflate.decompress_vec(data, &mut out, FlushDecompress::Finish).map_err(failed)?;
    window.extend_from_slice(&out);
    window.drain(..window.len().saturating_sub(WINDOW));
    Ok(out)
}

fn checksum(data: &[u8]) -> u32 {
    let mut words = data.chunks_exact(4);
    let sum = words
        .by_ref()
        .fold(0, |sum, w| sum ^ u32::from_le_bytes(w.try_into().unwrap()));
    sum ^ words.remainder().iter().fold(0, |rest, b| rest << 8 | u32::from(*b))
}

struct FolderReader<'a> {
    cabinets: &'a mut [Cabinet],
    folder: &'a Folder,
    blocks: &'a mut Blocks,
}

impl Read for FolderReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        while self.blocks.at == self.blocks.data.len() {
            let more = self.blocks.next(self.cabinets, self.folder).map_err(|e| match e {
                RustyRarError::Io(e) => e,
                e => io::Error::new(io::ErrorKind::InvalidData, e.to_string()),
            })?;
            if !more {
                return Ok(0);
            }
        }
        let rest = &self.blocks.data[self.blocks.at..];
        let len = buf.len().min(rest.len());
        buf[..len].copy_from_slice(&rest[..len]);
        self.blocks.at += len;
        self.blocks.position += len as u64;
        Ok(len)
    }
}

/// Another file of the same folder, by a name out of an archive.
pub fn neighbour(path: &Path, name: &str) -> Result<Box<dyn Source>, RustyRarError> {
    let missing = || {
        RustyRarError::InvalidInput(format!("'{name}' is missing; it holds a part of this archive"))
    };
    let plain = !name.is_empty() && !name.contains(['/', '\\', ':']) && name != "..";
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let same = |p: &PathBuf| {
        p.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase() == name.to_lowercase())
    };
    let found = fs::read_dir(dir)?.flatten().map(|e| e.path()).find(same);
    let found = found.filter(|p| plain && p.is_file()).ok_or_else(missing)?;
    Ok(Box::new(BufReader::new(File::open(found)?)))
}

pub struct CabImage(CabSet);

impl CabImage {
    pub fn open(path: &Path) -> Result<Self, RustyRarError> {
        let source = BufReader::new(crate::volumes::ArchiveFile::open(path)?);
        let set = CabSet::open(Box::new(source), &mut |name| neighbour(path, name))?;
        Ok(Self(set))
    }
}

impl Image for CabImage {
    fn items(&self) -> &[Item] {
        &self.0.items
    }

    fn read(&mut self, wanted: &[usize], visit: &mut Visit) -> Result<(), RustyRarError> {
        self.0.read(wanted, visit)
    }
}
