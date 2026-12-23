//! UDF, the file system of DVDs, Blu-ray discs, and the installation images of Windows.

use std::collections::HashSet;
use std::io::{Read, Seek};
use std::time::SystemTime;

use super::iso::read_extents;
use super::{
    Extents, Image, Item, MAX_DEPTH, MAX_ITEMS, Visit, bytes, damaged, join, read_at,
    time_with_zone, u16_at, u32_at, u64_at,
};
use crate::RustyRarError;

const SECTOR: u64 = 2048;
const MAX_DIR_BYTES: u64 = 256 * 1024 * 1024;

const FILE_ENTRY: u16 = 261;
const EXTENDED_FILE_ENTRY: u16 = 266;

enum Partition {
    /// A plain range of sectors: the first one, and how many.
    Range(u64, u64),
    /// Blocks that are the content of a file in another partition.
    File(Extents),
}

pub struct Udf<R> {
    source: R,
    partitions: Vec<Partition>,
    items: Vec<Item>,
    content: Vec<Extents>,
}

struct Node {
    is_dir: bool,
    is_link: bool,
    size: u64,
    modified: Option<SystemTime>,
    extents: Extents,
}

/// A block number and a partition.
type Place = (u32, u16);

/// Every structure starts with a tag that has its own checksum.
fn check_tag(data: &[u8]) -> Result<u16, RustyRarError> {
    let tag = bytes(data, 0, 16)?;
    let sum = tag
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != 4)
        .fold(0u8, |sum, (_, b)| sum.wrapping_add(*b));
    if sum != tag[4] {
        return Err(damaged("a UDF structure has a wrong checksum"));
    }
    u16_at(tag, 0)
}

fn timestamp(t: &[u8]) -> Option<SystemTime> {
    let kind = u16_at(t, 0).ok()?;
    let zone = ((kind << 4) as i16 >> 4) as i64;
    let zone = if (-1440..=1440).contains(&zone) { zone } else { 0 };
    let year = i32::from(u16_at(t, 2).ok()? as i16);
    let t = t.get(4..9)?;
    time_with_zone(year, t[0], t[1], t[2], t[3], t[4], zone)
}

/// Strings start with the size of their characters in bits.
fn text(data: &[u8]) -> String {
    match data.split_first() {
        Some((16, rest)) => super::utf16(rest, u16::from_be_bytes),
        Some((_, rest)) => rest.iter().map(|&b| char::from(b)).collect(),
        None => String::new(),
    }
}

impl<R: Read + Seek> Udf<R> {
    /// `None` when the image has no UDF.
    pub fn open(mut source: R) -> Result<Option<Self>, RustyRarError> {
        let marked = (16..32).any(|sector| {
            read_at(&mut source, sector * SECTOR, 6)
                .is_ok_and(|d| matches!(&d[1..6], b"NSR02" | b"NSR03"))
        });
        if !marked {
            return Ok(None);
        }
        let mut udf = Self {
            source,
            partitions: Vec::new(),
            items: Vec::new(),
            content: Vec::new(),
        };
        let root = udf.mount()?;
        let mut seen = HashSet::new();
        udf.walk(root, "", 0, &mut seen)?;
        Ok(Some(udf))
    }

    /// Find the partitions, and return the place of the root folder.
    fn mount(&mut self) -> Result<Place, RustyRarError> {
        let end = self.source.seek(std::io::SeekFrom::End(0))? / SECTOR;
        let anchor = [256, end.saturating_sub(257), end.saturating_sub(1)]
            .into_iter()
            .find_map(|sector| {
                let d = read_at(&mut self.source, sector * SECTOR, 512).ok()?;
                (check_tag(&d).ok()? == 2).then_some(d)
            })
            .ok_or_else(|| damaged("the UDF volume has no anchor"))?;
        let mut sequences = [(u32_at(&anchor, 20)?, u32_at(&anchor, 16)?), (u32_at(&anchor, 28)?, u32_at(&anchor, 24)?)]
            .into_iter();
        // The second one is a copy of the first.
        let mut volume = None;
        let mut ranges: Vec<(u16, u64, u64)> = Vec::new();
        while let (None, Some((start, len))) = (&volume, sequences.next()) {
            ranges.clear();
            for i in 0..u64::from(len).div_ceil(SECTOR).min(256) {
                let at = (u64::from(start) + i) * SECTOR;
                let Ok(d) = read_at(&mut self.source, at, SECTOR as usize) else {
                    break;
                };
                match check_tag(&d) {
                    Ok(5) => ranges.push((
                        u16_at(&d, 22)?,
                        u32_at(&d, 188)?.into(),
                        u32_at(&d, 192)?.into(),
                    )),
                    Ok(6) => volume = Some(d),
                    Ok(8) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        }
        let volume = volume.ok_or_else(|| damaged("the UDF volume has no description"))?;
        if u64::from(u32_at(&volume, 212)?) != SECTOR {
            return Err(RustyRarError::UnsupportedFormat(
                "UDF with blocks that do not have 2048 bytes".to_owned(),
            ));
        }

        let maps = bytes(&volume, 440, u32_at(&volume, 264)? as usize)?;
        let mut at = 0;
        let mut metadata = Vec::new();
        for _ in 0..u32_at(&volume, 268)? {
            let len = usize::from(bytes(maps, at, 2)?[1]);
            let map = bytes(maps, at, len.max(6))?;
            at += len.max(6);
            let number = match map[0] {
                1 => u16_at(map, 4)?,
                2 if bytes(map, 5, 23)?.starts_with(b"*UDF Metadata Partition") => {
                    metadata.push((self.partitions.len(), u16_at(map, 38)?, u32_at(map, 40)?, u32_at(map, 44)?));
                    u16_at(map, 38)?
                }
                _ => {
                    return Err(RustyRarError::UnsupportedFormat(
                        "UDF of a rewritable disc".to_owned(),
                    ));
                }
            };
            let range = ranges.iter().find(|r| r.0 == number);
            let range = range.ok_or_else(|| damaged("a UDF partition is missing"))?;
            self.partitions.push(Partition::Range(range.1, range.2));
        }
        for (index, number, file, mirror) in metadata {
            let base = ranges
                .iter()
                .find(|r| r.0 == number)
                .map(|r| Partition::Range(r.1, r.2))
                .ok_or_else(|| damaged("a UDF partition is missing"))?;
            // Until its own file is known, the entry stands for the partition below it.
            self.partitions[index] = base;
            let place = |block| (block, index as u16);
            let node = self.node(place(file)).or_else(|_| self.node(place(mirror)))?;
            self.partitions[index] = Partition::File(node.extents);
        }

        let set = self.block(long_place(bytes(&volume, 248, 16)?)?)?;
        if check_tag(&set)? != 256 {
            return Err(damaged("the UDF volume has no root folder"));
        }
        long_place(bytes(&set, 400, 16)?)
    }

    /// Where a run of blocks lies in the image.
    fn locate(&self, (block, partition): Place, len: u64) -> Result<Extents, RustyRarError> {
        let start = u64::from(block) * SECTOR;
        let outside = || damaged("a UDF address leads out of its partition");
        match self.partitions.get(usize::from(partition)).ok_or_else(outside)? {
            Partition::Range(first, count) => {
                if start + len > count * SECTOR {
                    return Err(outside());
                }
                Ok(vec![(Some(first * SECTOR + start), len)])
            }
            Partition::File(extents) => {
                let (mut skip, mut left) = (start, len);
                let mut found = Vec::new();
                for &(place, size) in extents {
                    if skip >= size {
                        skip -= size;
                        continue;
                    }
                    let part = (size - skip).min(left);
                    if part > 0 {
                        found.push((place.map(|p| p + skip), part));
                    }
                    left -= part;
                    skip = 0;
                }
                if left > 0 { Err(outside()) } else { Ok(found) }
            }
        }
    }

    fn read_all(&mut self, extents: &Extents) -> Result<Vec<u8>, RustyRarError> {
        let mut data = Vec::new();
        super::ExtentReader::new(&mut self.source, extents).read_to_end(&mut data)?;
        Ok(data)
    }

    fn block(&mut self, place: Place) -> Result<Vec<u8>, RustyRarError> {
        let extents = self.locate(place, SECTOR)?;
        self.read_all(&extents)
    }

    /// Read the description of a file or folder.
    fn node(&mut self, place: Place) -> Result<Node, RustyRarError> {
        let d = self.block(place)?;
        let (time, lengths) = match check_tag(&d)? {
            FILE_ENTRY => (84, 168),
            EXTENDED_FILE_ENTRY => (92, 208),
            _ => return Err(damaged("a UDF file has no description")),
        };
        let kind = d[27];
        let size = u64_at(&d, 56)?;
        let table = lengths + 8 + u32_at(&d, lengths)? as usize;
        let table_len = u32_at(&d, lengths + 4)? as usize;
        let mut list = bytes(&d, table, table_len)?.to_vec();
        let mut extents: Extents = Vec::new();
        let mut known = 0u64;
        let form = u16_at(&d, 34)? & 7;
        if form == 3 {
            // A small file lies in its own description.
            let inside = u64::from(place.0) * SECTOR + table as u64;
            let block = (inside / SECTOR) as u32;
            let place = self.locate((block, place.1), SECTOR)?[0].0;
            extents.push((place.map(|p| p + inside % SECTOR), table_len as u64));
            known = table_len as u64;
        } else {
            let step = match form {
                0 => 8,
                1 => 16,
                _ => return Err(damaged("a UDF file has an unknown layout")),
            };
            let mut at = 0;
            let mut chained = 0;
            while at + step <= list.len() && known < size {
                let ad = &list[at..at + step];
                at += step;
                let head = u32_at(ad, 0)?;
                let len = u64::from(head & 0x3FFF_FFFF);
                let to = (u32_at(ad, 4)?, if form == 0 { place.1 } else { u16_at(ad, 8)? });
                if len == 0 {
                    break;
                }
                match head >> 30 {
                    0 => extents.extend(self.locate(to, len)?),
                    3 => {
                        // The table goes on in another block.
                        chained += 1;
                        if chained > 100_000 {
                            return Err(damaged("a UDF file has no end"));
                        }
                        let next = self.block(to)?;
                        let len = u32_at(&next, 20)? as usize;
                        list = bytes(&next, 24, len)?.to_vec();
                        at = 0;
                        continue;
                    }
                    _ => extents.push((None, len)),
                }
                known += len;
            }
        }
        if known < size {
            return Err(damaged("a UDF file is cut short"));
        }
        // The last block is used only in part.
        let mut left = size;
        for extent in &mut extents {
            extent.1 = extent.1.min(left);
            left -= extent.1;
        }
        Ok(Node {
            is_dir: kind == 4,
            is_link: kind == 12,
            size,
            modified: timestamp(&d[time..time + 12]),
            extents,
        })
    }

    fn walk(
        &mut self,
        folder: Place,
        dir: &str,
        depth: usize,
        seen: &mut HashSet<Place>,
    ) -> Result<(), RustyRarError> {
        if depth > MAX_DEPTH || !seen.insert(folder) {
            return Err(damaged("a folder contains itself"));
        }
        let node = self.node(folder)?;
        if !node.is_dir || node.size > MAX_DIR_BYTES {
            return Err(damaged("a UDF folder is not one"));
        }
        let data = self.read_all(&node.extents)?;
        let mut at = 0;
        while at + 38 <= data.len() {
            let d = &data[at..];
            if check_tag(d)? != 257 {
                return Err(damaged("a UDF folder has an unknown entry"));
            }
            let flags = d[18];
            let name_len = usize::from(d[19]);
            let skipped = usize::from(u16_at(d, 36)?);
            let name = text(bytes(d, 38 + skipped, name_len)?);
            let place = long_place(bytes(d, 20, 16)?)?;
            at += (38 + skipped + name_len).next_multiple_of(4);
            // Deleted entries, and the one that leads back up.
            if flags & (4 | 8) != 0 || name.is_empty() {
                continue;
            }
            if self.items.len() >= MAX_ITEMS {
                return Err(damaged("the image has too many files"));
            }
            let node = self.node(place)?;
            let path = join(dir, &name.replace(['/', '\\'], "_"));
            self.items.push(Item {
                path: path.clone(),
                is_dir: node.is_dir,
                is_link: node.is_link,
                size: if node.is_dir { 0 } else { node.size },
                packed: None,
                modified: node.modified,
                method: (!node.is_dir).then_some("UDF"),
            });
            self.content.push(if node.is_dir { Vec::new() } else { node.extents });
            if node.is_dir {
                self.walk(place, &path, depth + 1, seen)?;
            }
        }
        Ok(())
    }
}

/// The address in a long allocation descriptor.
fn long_place(ad: &[u8]) -> Result<Place, RustyRarError> {
    Ok((u32_at(ad, 4)?, u16_at(ad, 8)?))
}

impl<R: Read + Seek> Image for Udf<R> {
    fn items(&self) -> &[Item] {
        &self.items
    }

    fn read(&mut self, wanted: &[usize], visit: &mut Visit) -> Result<(), RustyRarError> {
        read_extents(&mut self.source, &self.items, &self.content, wanted, visit)
    }
}
