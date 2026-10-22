//! A minimal host-filesystem browser for choosing files to insert into an
//! image. Directories are listed first, then files; typing filters the current
//! directory. Hidden entries (dotfiles) are omitted. Files can be ticked to
//! insert several at once; ticks survive moving between folders.

use std::path::PathBuf;

use ratatui::widgets::ListState;

pub struct FsEntry {
    pub name: String,
    pub is_dir: bool,
}

pub struct FileBrowser {
    pub dir: PathBuf,
    pub entries: Vec<FsEntry>,
    pub state: ListState,
    pub filter: String,
    /// Ticked files, in the order they were ticked (the insert order).
    pub picked: Vec<PathBuf>,
}

impl FileBrowser {
    pub fn new(start: PathBuf) -> Self {
        let mut browser = Self {
            dir: start,
            entries: Vec::new(),
            state: ListState::default(),
            filter: String::new(),
            picked: Vec::new(),
        };
        browser.reload();
        browser
    }

    fn reload(&mut self) {
        let mut dirs = Vec::new();
        let mut files = Vec::new();
        if let Ok(read) = std::fs::read_dir(&self.dir) {
            for entry in read.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    continue;
                }
                if entry.path().is_dir() {
                    dirs.push(name);
                } else {
                    files.push(name);
                }
            }
        }
        dirs.sort_by_key(|s| s.to_lowercase());
        files.sort_by_key(|s| s.to_lowercase());
        self.entries = dirs
            .into_iter()
            .map(|name| FsEntry { name, is_dir: true })
            .chain(files.into_iter().map(|name| FsEntry { name, is_dir: false }))
            .collect();
        self.filter.clear();
        self.select_first();
    }

    pub fn filtered(&self) -> Vec<&FsEntry> {
        let needle = self.filter.to_lowercase();
        self.entries
            .iter()
            .filter(|e| needle.is_empty() || e.name.to_lowercase().contains(&needle))
            .collect()
    }

    fn select_first(&mut self) {
        let has_any = !self.filtered().is_empty();
        self.state.select(has_any.then_some(0));
    }

    pub fn move_sel(&mut self, delta: isize) {
        let len = self.filtered().len();
        if len == 0 {
            self.state.select(None);
            return;
        }
        let current = self.state.selected().unwrap_or(0) as isize;
        self.state
            .select(Some((current + delta).rem_euclid(len as isize) as usize));
    }

    pub fn push_filter(&mut self, c: char) {
        self.filter.push(c);
        self.select_first();
    }

    pub fn pop_filter(&mut self) {
        self.filter.pop();
        self.select_first();
    }

    pub fn go_up(&mut self) {
        if let Some(parent) = self.dir.parent() {
            self.dir = parent.to_path_buf();
            self.reload();
        }
    }

    /// Tick or untick the highlighted file. Folders can't be ticked: returns
    /// `false` when the highlight isn't on a file.
    pub fn toggle_pick(&mut self) -> bool {
        let Some((name, is_dir)) = self
            .state
            .selected()
            .and_then(|i| self.filtered().get(i).map(|e| (e.name.clone(), e.is_dir)))
        else {
            return false;
        };
        if is_dir {
            return false;
        }
        let path = self.dir.join(name);
        match self.picked.iter().position(|p| *p == path) {
            Some(i) => {
                self.picked.remove(i);
            }
            None => self.picked.push(path),
        }
        true
    }

    /// Whether the entry `name` in the current folder is ticked.
    pub fn is_picked(&self, name: &str) -> bool {
        let path = self.dir.join(name);
        self.picked.contains(&path)
    }

    /// Act on the selection: descend into a directory (returns `None`) or choose
    /// a file (returns its path).
    pub fn enter(&mut self) -> Option<PathBuf> {
        let (name, is_dir) = self.state.selected().and_then(|i| {
            self.filtered().get(i).map(|e| (e.name.clone(), e.is_dir))
        })?;
        let path = self.dir.join(name);
        if is_dir {
            self.dir = path;
            self.reload();
            None
        } else {
            Some(path)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Space ticks files (never folders), ticks keep their order and survive
    /// moving between folders, and a second tick unticks.
    #[test]
    fn ticks_files_across_folders_in_order() {
        let root = std::env::temp_dir().join(format!("gwm-fb-ticks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("sub")).unwrap();
        for f in ["b.txt", "a.txt", "sub/c.txt"] {
            std::fs::write(root.join(f), "x").unwrap();
        }
        let mut fb = FileBrowser::new(root.clone());
        // Rows: sub/, a.txt, b.txt
        assert!(!fb.toggle_pick(), "a folder can't be ticked");
        fb.move_sel(2);
        assert!(fb.toggle_pick()); // b.txt
        fb.move_sel(-1);
        assert!(fb.toggle_pick()); // a.txt
        assert!(fb.is_picked("a.txt") && fb.is_picked("b.txt"));
        fb.state.select(Some(0));
        assert_eq!(fb.enter(), None, "Enter on a folder opens it");
        assert!(fb.toggle_pick()); // sub/c.txt
        fb.go_up();
        assert_eq!(fb.picked, vec![root.join("b.txt"), root.join("a.txt"), root.join("sub/c.txt")]);
        fb.move_sel(2); // b.txt
        assert!(fb.toggle_pick());
        assert_eq!(fb.picked, vec![root.join("a.txt"), root.join("sub/c.txt")], "a second tick unticks");
        let _ = std::fs::remove_dir_all(&root);
    }
}
