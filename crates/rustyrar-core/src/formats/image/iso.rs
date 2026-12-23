//! ISO 9660 with the Joliet and Rock Ridge extensions.

use std::collections::HashSet;
use std::io::{Read, Seek};

use super::{
    Extents, ExtentReader, Image, Item, MAX_DEPTH, MAX_ITEMS, Visit, bytes, damaged, join, read_at,
    time_with_zone, u16_at, u32_at, utf16,
};
use crate::RustyRarError;
use crate::names::{NameEncoding, decode_names};

const SECTOR: u64 = 2048;
const MAX_DIR_BYTES: u32 = 256 * 1024 * 1024;

pub struct Iso<R> {
    source: R,
    items: Vec<Item>,
    content: Vec<Extents>,
}

#[derive(Clone, Copy, PartialEq)]
enum Names {
    Plain,
    Joliet,
    /// With the number of bytes to skip in each system use area.
    RockRidge(usize),
}

struct Volume {
    block: u64,
    root: (u32, u32),
    names: Names,
}

/// What Rock Ridge says about an entry.
#[derive(Default)]
struct Extra {
    name: Option<Vec<u8>>,
    link: bool,
    modified: Option<std::time::SystemTime>,
    /// The entry stands for a folder that was moved here from a deeper level.
    child: Option<u32>,
    /// The folder was moved away, and is shown where it belongs.
    relocated: bool,
}

impl<R: Read + Seek> Iso<R> {
    pub fn open(mut source: R) -> Result<Self, RustyRarError> {
        let mut primary = None;
        let mut joliet = None;
        for sector in 16..16 + 64 {
            let Ok(d) = read_at(&mut source, sector * SECTOR, SECTOR as usize) else {
                break;
            };
            if &d[1..6] != b"CD001" || d[0] == 255 {
                break;
            }
            let volume = |names| {
                Ok::<_, RustyRarError>(Volume {
                    block: u64::from(u16_at(&d, 128)?).max(512),
                    root: (u32_at(&d, 156 + 2)?, u32_at(&d, 156 + 10)?),
                    names,
                })
            };
            match d[0] {
                1 if primary.is_none() => primary = Some(volume(Names::Plain)?),
                2 if matches!(&d[88..91], b"%/@" | b"%/C" | b"%/E") => {
                    joliet = Some(volume(Names::Joliet)?);
                }
                _ => {}
            }
        }
        let mut volume = primary.ok_or_else(|| damaged("no volume was found in the image"))?;
        if let Some(skip) = rock_ridge(&mut source, &volume)? {
            volume.names = Names::RockRidge(skip);
        } else if let Some(joliet) = joliet {
            volume = joliet;
        }
        let mut iso = Self { source, items: Vec::new(), content: Vec::new() };
        let mut seen = HashSet::new();
        iso.walk(&volume, volume.root, "", 0, &mut seen)?;
        Ok(iso)
    }

    fn walk(
        &mut self,
        volume: &Volume,
        (start, len): (u32, u32),
        dir: &str,
        depth: usize,
        seen: &mut HashSet<u32>,
    ) -> Result<(), RustyRarError> {
        if len > MAX_DIR_BYTES || depth > MAX_DEPTH {
            return Err(damaged("a folder is too large"));
        }
        // An empty folder may share its place with others; one that leads back to itself may not
        // be read again.
        if !seen.insert(start) {
            return Ok(());
        }
        let data = read_at(&mut self.source, u64::from(start) * volume.block, len as usize)?;
        let mut at = 0;
        // A file over 4 GB goes on in further records with the same name.
        let mut continues = false;
        while at < data.len() {
            let size = usize::from(data[at]);
            if size == 0 {
                // Records do not cross sectors.
                at = (at / SECTOR as usize + 1) * SECTOR as usize;
                continue;
            }
            let r = bytes(&data, at, size)?;
            at += size;
            let name_len = usize::from(bytes(r, 32, 1)?[0]);
            let raw = bytes(r, 33, name_len)?;
            if matches!(raw, [0] | [1]) {
                continue;
            }
            let extent = u32_at(r, 2)?;
            let bytes_long = u32_at(r, 10)?;
            let flags = r[25];
            let is_dir = flags & 2 != 0;
            let more = flags & 0x80 != 0;
            let place = (u64::from(extent) + u64::from(r[1])) * volume.block;
            let piece = (Some(place), u64::from(bytes_long));
            if continues && !is_dir {
                if let (Some(item), Some(extents)) = (self.items.last_mut(), self.content.last_mut()) {
                    item.size += piece.1;
                    extents.push(piece);
                }
                continues = more;
                continue;
            }
            continues = more && !is_dir;

            let mut extra = Extra::default();
            let mut name = match volume.names {
                Names::Joliet => utf16(raw, u16::from_be_bytes),
                Names::Plain => String::from_utf8_lossy(raw).into_owned(),
                Names::RockRidge(skip) => {
                    let used = 33 + name_len + (1 - name_len % 2);
                    let area = r.get(used + skip..).unwrap_or_default();
                    extra = self.extra(volume, area)?;
                    match &extra.name {
                        // Nothing says which character set it is; today it is UTF-8.
                        Some(name) => decode_names(&[(name, false)], NameEncoding::Auto).remove(0),
                        None => String::from_utf8_lossy(raw).into_owned(),
                    }
                }
            };
            if extra.relocated {
                continue;
            }
            if extra.name.is_none() && !is_dir {
                // "NAME.EXT;1", and "NAME.;1" without an extension.
                if let Some((stem, version)) = name.rsplit_once(';') {
                    if version.bytes().all(|b| b.is_ascii_digit()) {
                        name = stem.to_owned();
                    }
                }
                if volume.names != Names::Joliet {
                    name = name.trim_end_matches('.').to_owned();
                }
            }
            let t = &r[18..25];
            let zone = i64::from(t[6] as i8) * 15;
            let recorded = time_with_zone(1900 + i32::from(t[0]), t[1], t[2], t[3], t[4], t[5], zone);
            // A slash in a name would make folders out of it.
            let path = join(dir, &name.replace(['/', '\\'], "_"));
            if self.items.len() >= MAX_ITEMS {
                return Err(damaged("the image has too many files"));
            }
            let mut folder = is_dir.then_some((extent, bytes_long));
            if let Some(child) = extra.child {
                // Its own first record knows how long the moved folder is.
                let head = read_at(&mut self.source, u64::from(child) * volume.block, 34)?;
                folder = Some((child, u32_at(&head, 10)?));
            }
            self.items.push(Item {
                path: path.clone(),
                is_dir: folder.is_some(),
                is_link: extra.link,
                size: if folder.is_some() { 0 } else { piece.1 },
                packed: None,
                modified: extra.modified.or(recorded),
                method: folder.is_none().then_some("ISO"),
            });
            self.content.push(if folder.is_some() { Vec::new() } else { vec![piece] });
            if let Some(folder) = folder {
                self.walk(volume, folder, &path, depth + 1, seen)?;
            }
        }
        Ok(())
    }

    fn extra(&mut self, volume: &Volume, area: &[u8]) -> Result<Extra, RustyRarError> {
        let mut extra = Extra::default();
        let mut area = area.to_vec();
        // The area may go on elsewhere, and there again.
        for _ in 0..32 {
            let mut next = None;
            let mut at = 0;
            while let Some(head) = area.get(at..at + 4) {
                let len = usize::from(head[2]);
                let Some(field) = area.get(at..at + len).filter(|_| len >= 4) else {
                    break;
                };
                match &field[..2] {
                    b"NM" if len > 5 && field[4] & 6 == 0 => {
                        extra.name.get_or_insert_default().extend_from_slice(&field[5..]);
                    }
                    b"PX" if len >= 8 => extra.link = u32_at(field, 4)? & 0o170000 == 0o120000,
                    b"SL" => extra.link = true,
                    b"TF" if len > 5 => extra.modified = modified(field),
                    b"CL" if len >= 8 => extra.child = Some(u32_at(field, 4)?),
                    b"RE" => extra.relocated = true,
                    b"CE" if len >= 28 => {
                        let block = u64::from(u32_at(field, 4)?) * volume.block;
                        next = Some((block + u64::from(u32_at(field, 12)?), u32_at(field, 20)?));
                    }
                    b"ST" => break,
                    _ => {}
                }
                at += len;
            }
            match next {
                Some((place, len)) if len <= 64 * 1024 => {
                    area = read_at(&mut self.source, place, len as usize)?;
                }
                _ => break,
            }
        }
        Ok(extra)
    }
}

/// The time of the last change out of a TF field.
fn modified(field: &[u8]) -> Option<std::time::SystemTime> {
    let flags = field[4];
    if flags & 2 == 0 {
        return None;
    }
    let long = flags & 0x80 != 0;
    let skip = usize::from(flags & 1); // the creation time comes first
    let t = field.get(5 + skip * if long { 17 } else { 7 }..)?;
    if !long {
        let t = t.get(..7)?;
        let zone = i64::from(t[6] as i8) * 15;
        return time_with_zone(1900 + i32::from(t[0]), t[1], t[2], t[3], t[4], t[5], zone);
    }
    let digits = |at: usize, len: usize| {
        std::str::from_utf8(t.get(at..at + len)?).ok()?.parse::<i32>().ok()
    };
    let two = |at: usize| digits(at, 2).map(|n| n as u8);
    let zone = i64::from(*t.get(16)? as i8) * 15;
    time_with_zone(digits(0, 4)?, two(4)?, two(6)?, two(8)?, two(10)?, two(12)?, zone)
}

/// Whether the volume has Rock Ridge names, and how many bytes to skip before them.
fn rock_ridge<R: Read + Seek>(
    source: &mut R,
    volume: &Volume,
) -> Result<Option<usize>, RustyRarError> {
    let sector = read_at(source, u64::from(volume.root.0) * volume.block, SECTOR as usize)?;
    // The first record is the folder itself; its name is one byte long.
    let first = bytes(&sector, 0, usize::from(sector[0]))?;
    let area = first.get(34..).unwrap_or_default();
    // "SP" comes first, except on CD-ROM XA discs, where 14 other bytes do.
    let sp = [0, 14].into_iter().find_map(|at| {
        area.get(at..at + 7).filter(|f| f.starts_with(b"SP") && f[4..6] == [0xBE, 0xEF])
    });
    let Some(skip) = sp.map(|f| usize::from(f[6])) else {
        return Ok(None);
    };
    // SUSP alone does not mean that there are names.
    let mut at = 0;
    while let Some(&size) = sector.get(at).filter(|s| **s > 0) {
        let record = sector.get(at..at + usize::from(size)).unwrap_or_default();
        if record.windows(2).any(|w| w == b"NM") {
            return Ok(Some(skip));
        }
        at += usize::from(size);
    }
    Ok(None)
}

impl<R: Read + Seek> Image for Iso<R> {
    fn items(&self) -> &[Item] {
        &self.items
    }

    fn read(&mut self, wanted: &[usize], visit: &mut Visit) -> Result<(), RustyRarError> {
        read_extents(&mut self.source, &self.items, &self.content, wanted, visit)
    }
}

/// Files in the order in which they lie in the image.
pub(super) fn read_extents<R: Read + Seek>(
    source: &mut R,
    items: &[Item],
    content: &[Extents],
    wanted: &[usize],
    visit: &mut Visit,
) -> Result<(), RustyRarError> {
    let mut wanted = wanted.to_vec();
    wanted.sort_by_key(|&i| content[i].first().and_then(|e| e.0));
    for index in wanted {
        let mut reader = ExtentReader::new(source, &content[index]);
        visit(index, &items[index], &mut reader)?;
    }
    Ok(())
}
