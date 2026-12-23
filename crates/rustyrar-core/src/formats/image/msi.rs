//! Installers of Windows programs: a small database that says where the files of its cabinets
//! belong.

use std::collections::{HashMap, HashSet};
use std::io::{self, BufReader, Seek};
use std::path::{Path, PathBuf};

use ::msi::{Package, Row, Select};

use super::cab::{self, CabSet, Source};
use super::{Image, Item, MAX_DEPTH, Visit, damaged};
use crate::RustyRarError;
use crate::volumes::ArchiveFile;

type Database = Package<BufReader<ArchiveFile>>;

enum Content {
    /// A file of a cabinet, by the number of the cabinet and the name in it.
    Packed(usize, String),
    /// A stream of the database itself.
    Stream(String),
}

pub struct Msi {
    path: PathBuf,
    database: Database,
    cabinets: Vec<String>,
    items: Vec<Item>,
    content: Vec<Content>,
}

/// "SHORT~1.TXT|Long name.txt" -> "Long name.txt"
fn long_name(name: &str) -> &str {
    name.split_once('|').map_or(name, |(_, long)| long)
}

fn string(row: &Row, column: &str) -> String {
    let value = row.has_column(column).then(|| row[column].as_str().map(str::to_owned));
    value.flatten().unwrap_or_default()
}

fn number(row: &Row, column: &str) -> i64 {
    let value = row.has_column(column).then(|| row[column].as_int());
    value.flatten().unwrap_or_default().into()
}

/// The folder where the files of a directory go.
fn folder(directories: &HashMap<String, (String, String)>, id: &str) -> String {
    let mut parts = Vec::new();
    let mut id = id;
    while let Some((parent, name)) = directories.get(id) {
        // "target:source"; a dot stands for the folder above.
        let name = long_name(name.split(':').next().unwrap_or_default());
        let root = parent.is_empty() || parent == id;
        if name != "." && !name.is_empty() && !(root && name == "SourceDir") {
            parts.push(name);
        }
        if root || parts.len() > MAX_DEPTH {
            break;
        }
        id = parent;
    }
    parts.reverse();
    parts.join("/")
}

impl Msi {
    pub fn open(path: &Path) -> Result<Self, RustyRarError> {
        let source = BufReader::new(ArchiveFile::open(path)?);
        let mut database = Package::open(source)?;
        let mut rows = |table: &str| -> Result<Vec<Row>, RustyRarError> {
            if !database.has_table(table) {
                return Ok(Vec::new());
            }
            Ok(database.select_rows(Select::table(table))?.collect())
        };
        let directories: HashMap<_, _> = rows("Directory")?
            .iter()
            .map(|r| (string(r, "Directory"), (string(r, "Directory_Parent"), string(r, "DefaultDir"))))
            .collect();
        let components: HashMap<_, _> = rows("Component")?
            .iter()
            .map(|r| (string(r, "Component"), string(r, "Directory_")))
            .collect();
        let mut media: Vec<(i64, String)> = rows("Media")?
            .iter()
            .map(|r| (number(r, "LastSequence"), string(r, "Cabinet")))
            .collect();
        media.sort();
        let files = rows("File")?;
        if media.is_empty() && database.has_stream("MergeModule.CABinet") {
            media.push((i64::MAX, "#MergeModule.CABinet".to_owned()));
        }

        let mut msi = Self {
            path: path.to_path_buf(),
            cabinets: media.iter().map(|m| m.1.clone()).collect(),
            database,
            items: Vec::new(),
            content: Vec::new(),
        };
        let mut taken = HashSet::new();
        for file in &files {
            let sequence = number(file, "Sequence");
            let Some(cabinet) = media.iter().position(|m| m.0 >= sequence && !m.1.is_empty()) else {
                continue; // lies next to the database, so it is not in it
            };
            let component = components.get(&string(file, "Component_"));
            let dir = component.map(|c| folder(&directories, c)).unwrap_or_default();
            let name = string(file, "FileName");
            let name = long_name(&name).replace(['/', '\\'], "_");
            // Versions for different systems can go to the same place.
            let mut path = super::join(&dir, &name);
            for n in 2.. {
                if taken.insert(path.to_lowercase()) {
                    break;
                }
                let (stem, ext) = match name.rsplit_once('.') {
                    Some((stem, ext)) => (stem, format!(".{ext}")),
                    None => (&name[..], String::new()),
                };
                path = super::join(&dir, &format!("{stem} ({n}){ext}"));
            }
            msi.items.push(Item {
                path,
                size: number(file, "FileSize").max(0) as u64,
                method: Some("CAB"),
                ..Default::default()
            });
            msi.content.push(Content::Packed(cabinet, string(file, "File")));
        }
        if files.is_empty() {
            msi.list_streams()?;
        }
        Ok(msi)
    }

    /// A patch, or a database without files: show what it consists of.
    fn list_streams(&mut self) -> Result<(), RustyRarError> {
        let names: Vec<String> = self.database.streams().collect();
        for name in names {
            let Ok(mut stream) = self.database.read_stream(&name) else {
                continue;
            };
            let size = stream.seek(io::SeekFrom::End(0))?;
            let shown: String = name
                .chars()
                .map(|c| if c.is_control() || "/\\:*?\"<>|".contains(c) { '_' } else { c })
                .collect();
            self.items.push(Item { path: shown, size, method: Some("Store"), ..Default::default() });
            self.content.push(Content::Stream(name));
        }
        Ok(())
    }
}

/// Open a cabinet in the database ("#name"), or one that lies next to it.
fn open_cabinet(
    database: &mut Database,
    path: &Path,
    name: &str,
) -> Result<Box<dyn Source>, RustyRarError> {
    let inside = name.strip_prefix('#');
    let stream = inside.unwrap_or(name);
    if inside.is_some() || database.has_stream(stream) {
        // Reading jumps between the parts of a cabinet, which is slow in a compound file.
        let mut copy = tempfile::tempfile()?;
        io::copy(&mut database.read_stream(stream)?, &mut copy)?;
        return Ok(Box::new(BufReader::new(copy)));
    }
    cab::neighbour(path, name)
}

impl Image for Msi {
    fn items(&self) -> &[Item] {
        &self.items
    }

    fn read(&mut self, wanted: &[usize], visit: &mut Visit) -> Result<(), RustyRarError> {
        let mut packed: HashMap<usize, HashMap<&str, usize>> = HashMap::new();
        for &index in wanted {
            match &self.content[index] {
                Content::Packed(cabinet, name) => {
                    packed.entry(*cabinet).or_default().insert(name, index);
                }
                Content::Stream(name) => {
                    let mut stream = self.database.read_stream(name)?;
                    visit(index, &self.items[index], &mut stream)?;
                }
            }
        }
        for (cabinet, name) in self.cabinets.iter().enumerate() {
            let Some(mut files) = packed.remove(&cabinet) else {
                continue;
            };
            let (database, path) = (&mut self.database, &self.path);
            let first = open_cabinet(database, path, name)?;
            let mut set = CabSet::open(first, &mut |name| open_cabinet(database, path, name))?;
            let found: HashMap<usize, usize> = set
                .items
                .iter()
                .enumerate()
                .filter_map(|(i, item)| Some((i, files.remove(&item.path[..])?)))
                .collect();
            if let Some(index) = files.into_values().next() {
                let name = &self.items[index].path;
                return Err(damaged(&format!("the content of '{name}' is missing")));
            }
            let places: Vec<usize> = found.keys().copied().collect();
            let items = &self.items;
            set.read(&places, &mut |place, stored, content| {
                let index = found[&place];
                let item = Item { modified: stored.modified, ..items[index].clone() };
                visit(index, &item, content)
            })?;
        }
        Ok(())
    }
}
