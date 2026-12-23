//! Archives in archives, opened in the same window.

use super::*;
use opened::OpenedFile;
use rsarchive_core::archive_folder_stem;

/// An archive with another one open in it.
pub struct Outer {
    pub listing: Arc<ArchiveListing>,
    password: Option<String>,
    names: NameEncoding,
    /// The folder that was shown.
    dir: String,
    /// The inner archive, and where it was unpacked to.
    entry: String,
    file: PathBuf,
}

impl ArchiverApp {
    /// Open an unpacked archive. It replaces the one on the screen only if it can be read.
    pub fn enter(&mut self, entry: String, unpacked: opened::Unpacked) {
        let Some(listing) = self.listing.clone() else {
            return;
        };
        let password = self.archive_password.clone();
        let file = unpacked.file.clone();
        let archive = listing.archive_path.clone();
        let copy = OpenedFile::shown(archive, password.clone(), self.names, self.view.editable, entry.clone(), unpacked);
        let outer = Outer {
            listing,
            password,
            names: self.names,
            dir: self.view.dir().to_owned(),
            entry,
            file: file.clone(),
        };
        self.entering = Some((outer, copy));
        self.start(Job::Open(file));
    }

    /// The inner archive could not be opened, so the outer one stays.
    pub fn abandon_entering(&mut self) {
        if let Some((outer, _)) = self.entering.take() {
            self.archive_password = outer.password;
            self.names = outer.names;
            self.password_path = Some(outer.listing.archive_path.clone());
        }
    }

    /// An archive was opened: one in the archive on the screen, the same one again, or another.
    pub fn show_listing(&mut self, listing: ArchiveListing) {
        let path = &listing.archive_path;
        match self.entering.take() {
            Some((outer, copy)) if outer.file == *path => {
                self.outer.push(outer);
                self.opened.push(copy);
                self.filter.clear();
            }
            _ if self.listing.as_ref().is_some_and(|l| l.archive_path == *path) => {}
            _ => {
                self.leave(0);
            }
        }
        self.listing = Some(Arc::new(listing));
    }

    /// Forget the archives from `level` on. Those with changes stay as opened files, and the
    /// user is asked about them.
    fn leave(&mut self, level: usize) -> Option<Outer> {
        let mut left = self.outer.split_off(level);
        for outer in left.iter().rev() {
            let Some(index) = self.opened.iter().position(|f| f.is_shown_at(&outer.file)) else {
                continue;
            };
            let needed = self.opened.iter().any(|f| f.is_from(&outer.file));
            if !self.opened[index].hide() && !needed {
                self.opened.remove(index);
            }
        }
        (!left.is_empty()).then(|| left.swap_remove(0))
    }

    /// Go back to one of the outer archives, counted from the outermost.
    pub fn step_out(&mut self, level: usize) {
        let Some(back) = self.leave(level) else {
            return;
        };
        self.archive_password = back.password;
        self.names = back.names;
        self.password_path = Some(back.listing.archive_path.clone());
        self.filter.clear();
        self.toast = None;
        self.last_error = None;
        self.view.come_back(&back.listing, back.dir, &back.entry);
        self.listing = Some(back.listing);
    }

    pub fn forget_archive(&mut self) {
        self.leave(0);
        self.listing = None;
        self.filter.clear();
    }

    /// Show the folder that the archive is in.
    pub fn close_archive(&mut self) {
        let Some(path) = self.outermost().map(Path::to_path_buf) else {
            return;
        };
        self.forget_archive();
        self.browse(path.parent().map(Path::to_path_buf), vec![path]);
    }

    /// One folder up, and from the top level of an archive to where it is.
    pub fn go_up(&mut self, busy: bool) {
        if !self.view.dir().is_empty() {
            self.view.go_up();
        } else if !busy && !self.outer.is_empty() {
            self.step_out(self.outer.len() - 1);
        } else if !busy {
            self.close_archive();
        }
    }

    pub fn can_go_up(&self, busy: bool) -> bool {
        !busy || !self.view.dir().is_empty()
    }

    /// Show a changed listing wherever its archive is open.
    pub fn refresh_listing(&mut self, listing: ArchiveListing) {
        let listing = Arc::new(listing);
        let shown = self.listing.iter_mut();
        for old in shown.chain(self.outer.iter_mut().map(|o| &mut o.listing)) {
            if old.archive_path == listing.archive_path {
                *old = listing.clone();
            }
        }
    }

    /// The file on the disk that everything on the screen is in.
    pub fn outermost(&self) -> Option<&Path> {
        let listing = self.outer.first().map(|o| &o.listing).or(self.listing.as_ref())?;
        Some(&listing.archive_path)
    }

    /// An inner archive lies in a temporary folder, so "here" is next to the outermost one.
    pub fn outside(&self, archive: &Path, target: ExtractTarget) -> ExtractTarget {
        let Some(outer) = self.outer.first() else {
            return target;
        };
        let base = outer.listing.archive_path.parent().unwrap_or(Path::new("."));
        match target {
            ExtractTarget::Here => ExtractTarget::Custom(base.to_path_buf()),
            ExtractTarget::ToFolder => ExtractTarget::Custom(base.join(archive_folder_stem(archive))),
            custom => custom,
        }
    }

    /// Closing the window leaves the inner archives, so that changes in them are not lost.
    /// Returns whether there is something to ask about.
    pub fn leave_before_closing(&mut self) -> bool {
        let changed = self.opened.iter().any(|f| f.is_shown() && f.unsaved());
        if changed {
            self.step_out(0);
        }
        changed
    }
}
