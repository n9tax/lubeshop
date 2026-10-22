//! Application state and the event loop.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Result;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::widgets::ListState;
use ratatui::DefaultTerminal;

use gwm_core::archive::{RemoteFile, SearchHit};
use gwm_core::convert;
use gwm_core::formats;
use gwm_core::imagefs::{CreateOption, FileEntry, FsKind, FsUsage, ImageFs};
use gwm_core::library::{check_integrity, Integrity};
use gwm_core::models::{MediaItem, MediaKind, NewMediaItem, Source};
use gwm_core::Core;

use crate::count_job::{CountJob, CountState};
use crate::diag_job::DiagJob;
use crate::condition_job::ConditionJob;
use crate::disk_test_job::DiskTestJob;
use crate::scan_job::ScanJob;
use crate::convert_job::ConvertJob;
use crate::gotek_job::GotekJob;
use crate::index_job::IndexJob;
use crate::update_job::{UpdateApplyJob, UpdateCheckJob};
use crate::usb_job::{UsbArrival, UsbImportJob, UsbWatchJob};
use crate::verify_job::VerifyJob;
use crate::version_job::{VersionJob, VersionState};
use gwm_core::convert::GotekFormat;
use gwm_core::usb::UsbDrive;
use crate::download_job::{DlOutcome, DownloadJob};
use crate::file_browser::FileBrowser;
use crate::install_job::InstallJob;
use crate::net_job::{NetJob, NetRequest, NetResult};
use crate::read_job::ReadJob;
use crate::rpm_job::RpmJob;
use crate::ti99_job::Ti99Job;
use crate::text_input::TextInput;
use crate::theme::{self, Theme};
use crate::write_job::WriteJob;

pub const MENU_ITEMS: [&str; 18] = [
    "Read a disk",
    "Batch read a disk set",
    "Write a disk",
    "Test disk media",
    "Identify disk format",
    "Custom disk formats",
    "Reset the device",
    "Test drive RPM",
    "Drive diagnostic",
    "Clean drive",
    "Library",
    "New image",
    "Import from archive.org",
    "Tools",
    "Settings",
    "Quit",
    "Repair / condition a disk",
    "Batch write a disk set",
];

/// The core for a test. It never touches the user's things:
/// - the Greaseweazle is left alone (no `gw info` probe, no timing push), so a
///   test run can't disturb a read or write in a running copy of the app;
/// - the store is a throwaway folder: XDG config/data point into the temp dir,
///   so the store locator, settings.toml and catalog are the test's own. Tests
///   used to open the user's real store, and their parallel settings saves
///   once deleted its settings.toml (and with it the drive tuning).
#[cfg(test)]
pub fn test_core() -> Core {
    static HOME: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    let home = HOME.get_or_init(|| {
        let h = std::env::temp_dir().join(format!("lubeshop-test-home-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&h);
        std::fs::create_dir_all(h.join("config")).unwrap();
        std::fs::create_dir_all(h.join("data")).unwrap();
        std::env::set_var("LUBESHOP_NO_DEVICE", "1");
        // XDG for Linux; HOME for macOS, whose app folders hang off it.
        std::env::set_var("XDG_CONFIG_HOME", h.join("config"));
        std::env::set_var("XDG_DATA_HOME", h.join("data"));
        std::env::set_var("HOME", &h);
        h
    });
    // Check where the store would be *before* Core::init writes anything, so
    // a platform the redirect doesn't reach fails here instead of touching the
    // real store.
    let paths = gwm_core::AppPaths::discover().unwrap();
    assert!(
        paths.store_dir.starts_with(home),
        "a test must never open the real store (got {})",
        paths.store_dir.display()
    );
    Core::init().unwrap()
}

/// The main menu's three columns: a heading, and the `MENU_ITEMS` indices under
/// it, top to bottom. Every item appears exactly once; `MENU_ITEMS`/`MENU_KEYS`
/// keep their order, so accelerator letters and `activate_menu` are unchanged.
pub const MENU_COLUMNS: [(&str, &[usize]); 3] = [
    // Getting data on and off disks, and managing it.
    ("I/O Operations", &[0, 1, 2, 17, 4, 10, 11, 12]),
    // Checking and looking after disks, drives and the device.
    ("Diagnostic / Repair", &[3, 16, 7, 8, 9, 6]),
    // Setting the app up (and leaving it).
    ("Settings", &[5, 13, 14, 15]),
];

/// Where menu item `i` sits: (column, row) in `MENU_COLUMNS`.
pub fn menu_position(i: usize) -> (usize, usize) {
    MENU_COLUMNS
        .iter()
        .enumerate()
        .find_map(|(c, (_, items))| items.iter().position(|&x| x == i).map(|r| (c, r)))
        .unwrap_or((0, 0))
}

/// One accelerator letter per menu item (parallel to `MENU_ITEMS`): pressing
/// it jumps straight to that screen, no scrolling. Each letter occurs in its
/// label, where the menu underlines it — the first letter where that's
/// unambiguous, otherwise a later one (Reset → e, Test drive RPM → P, Clean
/// drive → v, archive → a). `q`, `u` (update), `j`/`k` (navigation) stay free.
pub const MENU_KEYS: [char; 18] = [
    'r', // Read a disk
    'b', // Batch read a disk set
    'w', // Write a disk
    'm', // Test disk media
    'i', // Identify disk format
    'c', // Custom disk formats
    'e', // Reset the device
    'p', // Test drive RPM
    'd', // Drive diagnostic
    'v', // Clean drive
    'l', // Library
    'n', // New image
    'a', // Import from archive.org
    't', // Tools
    's', // Settings
    'q', // Quit
    'o', // Repair / condition a disk
    'h', // Batch write a disk set ("Batc_h_": every other letter is taken)
];

/// Where a menu label's accelerator letter sits, for underlining: the first
/// case-insensitive match, preferring an exact-case one (`P` in `RPM`).
pub fn menu_key_pos(label: &str, key: char) -> Option<usize> {
    let up = key.to_ascii_uppercase();
    label
        .char_indices()
        .find(|(_, ch)| *ch == up)
        .or_else(|| label.char_indices().find(|(_, ch)| ch.eq_ignore_ascii_case(&key)))
        .map(|(i, _)| i)
}

/// Rows on the settings screen.
pub const SETTINGS_ROWS: usize = 5;
/// The settings row that edits the drive-diagnostic command.
pub const SETTINGS_DIAG_ROW: usize = 4;

/// A tunable Greaseweazle drive-delay parameter, matching a `gw delays --<name>`.
pub struct TuneParam {
    pub name: &'static str,
    pub label: &'static str,
    pub unit: &'static str,
    pub step: u32,
    pub max: u32,
    pub default: u32,
}

pub const TUNE_PARAMS: &[TuneParam] = &[
    TuneParam { name: "step", label: "Step delay", unit: "µs", step: 1000, max: 60000, default: 10000 },
    TuneParam { name: "settle", label: "Settle time", unit: "ms", step: 5, max: 500, default: 15 },
    TuneParam { name: "motor", label: "Motor delay", unit: "ms", step: 50, max: 3000, default: 750 },
    TuneParam { name: "select", label: "Select delay", unit: "µs", step: 5, max: 5000, default: 10 },
    TuneParam { name: "watchdog", label: "Watchdog", unit: "ms", step: 1000, max: 60000, default: 10000 },
    TuneParam { name: "pre-write", label: "Pre-write", unit: "µs", step: 50, max: 5000, default: 100 },
    TuneParam { name: "post-write", label: "Post-write", unit: "µs", step: 100, max: 10000, default: 1000 },
    TuneParam { name: "index-mask", label: "Index mask", unit: "µs", step: 50, max: 5000, default: 200 },
];

/// Drive selectors offered by the picker. `a` is first because the reference rig
/// answers to the twisted-cable end; unit numbers remain available.
pub const DRIVE_OPTIONS: [(&str, &str); 5] = [
    ("a", "Drive A   (twisted-cable end)"),
    ("b", "Drive B"),
    ("0", "Unit 0"),
    ("1", "Unit 1"),
    ("2", "Unit 2"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Menu,
    Library,
    LibraryConfirmDelete,
    LibraryRename,
    LibraryMove,
    EditNotes,
    NewFolder,
    FormatPicker,
    DrivePicker,
    NameInput,
    ReadOptions,
    Reading,
    ReadDone,
    /// Disk media test: pick the media type, confirm (it erases), run, report.
    TestMedia,
    TestConfirm,
    Testing,
    TestDone,
    /// Experimental conditioning of a tested disk's flagged tracks.
    ConditionConfirm,
    Conditioning,
    ConditionDone,
    /// Batch write: tick the images in the chosen folder, in write order.
    BatchWriteSelect,
    /// Between disks of a batch write: "insert disk N" (confirm to erase it).
    BatchWritePrompt,
    /// Batch read set-up: the set's name, how many disks, which folder.
    BatchSetup,
    /// Between disks of a batch read: "insert disk N", results so far, summary.
    BatchPrompt,
    /// Live drive diagnostic: set-up form, then the running session.
    DiagOptions,
    Diag,
    /// Head-cleaning set-up (drive geometry) before the zig-zag runs.
    CleanOptions,
    /// A surface scan sweeping every track, then its result.
    Scanning,
    WriteSource,
    WriteFluxMode,
    WriteConfirm,
    Writing,
    WriteDone,
    /// TI-99 physical read/write (via the HFE + xhm99 pipeline).
    Ti99Transfer,
    Ti99Done,
    Settings,
    Converting,
    /// Import an IPF: choose flux master (.hfe) vs decoded image (.adf).
    IpfChoice,
    /// A thumb drive was plugged in: offer to import its images.
    UsbDetected,
    /// Copying a plugged-in drive's images into the library (with progress).
    UsbImporting,
    /// Reading a just-written exact copy back to check it landed.
    Verifying,
    /// "Identify disk format" result: observed geometry + matching formats.
    IdentifyDone,
    /// The user's own gw disk formats: list, add, delete.
    CustomFormats,
    /// The new-custom-format form.
    CustomFormatForm,
    Browse,
    BrowseInput,
    BrowseConfirmDelete,
    FileBrowse,
    HexView,
    TextEdit,
    NewImageName,
    Tools,
    ToolConfirm,
    Installing,
    DriverPicker,
    OptionPicker,
    DriveTuning,
    TuningSaveName,
    TuningProfiles,
    ArchiveSearch,
    ArchiveFetching,
    ArchiveResults,
    ArchiveFiles,
    ArchiveDownloading,
    GotekFormat,
    GotekDrive,
    GotekName,
    GotekSending,
    GotekDone,
}

/// Whether the shared driver/option pickers are serving a browse or a create.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PickMode {
    Browse,
    Create,
}

/// The Tools-menu index of the external tool a driver needs, so an uninstalled
/// driver can jump straight to it. `None` for TRS-80 (decoded in-crate, no tool).
fn tool_index_for_driver(driver: FsKind) -> Option<usize> {
    let cmd = match driver {
        FsKind::Cpm => "cpmls",
        FsKind::Fat => "mdir",
        FsKind::Cbm => "c1541",
        FsKind::Amiga => "xdftool",
        FsKind::Apple => "applecommander-ac",
        FsKind::Ti99 => "xdm99",
        FsKind::Mac => "hmount",
        FsKind::Trs => return None,
    };
    gwm_core::tools::TOOLS.iter().position(|t| t.cmd == cmd)
}

/// What the level-by-level folder picker is choosing a folder for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MovePurpose {
    /// Move the selected library file into the chosen folder.
    MoveFile,
    /// Choose where a batch read saves its disks.
    BatchFolder,
    /// Choose the folder a batch write takes its images from.
    BatchWriteFolder,
}

/// How one disk of a batch read went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchDisk {
    pub disk: u32,
    pub ok: bool,
    /// The saved file name (on success).
    pub file: Option<String>,
    /// Sector summary on success, the reason on failure, or "skipped".
    pub detail: String,
}

/// A multi-disk read: one program on several floppies, read one after another
/// into one folder as `<name>-disk1`, `<name>-disk2`, … with one format/drive
/// choice for the whole set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchRead {
    pub name: String,
    pub count: u32,
    pub dir: PathBuf,
    /// The disk to read next (1-based).
    pub next: u32,
    /// The latest result for each disk tried so far, in disk order.
    pub results: Vec<BatchDisk>,
    /// Set when the user ends the batch before the last disk.
    pub stopped: bool,
}

impl BatchRead {
    /// Every disk has been dealt with, or the user ended the batch.
    pub fn finished(&self) -> bool {
        self.stopped || self.next > self.count
    }

    /// The latest result for `disk`, if it has been tried.
    pub fn result(&self, disk: u32) -> Option<&BatchDisk> {
        self.results.iter().find(|r| r.disk == disk)
    }

    /// Record a disk's result (replacing an earlier attempt) and move on if it
    /// read, or was skipped; a failed disk stays current so it can be retried.
    fn record(&mut self, result: BatchDisk, advance: bool) {
        self.results.retain(|r| r.disk != result.disk);
        self.results.push(result);
        self.results.sort_by_key(|r| r.disk);
        if advance {
            self.next += 1;
        }
    }
}

/// How one image of a batch write gets onto a disk — the same choices a
/// single write makes by default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WritePlan {
    /// A flux capture played back exactly (no format), then read back to check.
    Flux,
    /// A Teledisk/ImageDisk container, through the exact-copy path.
    Container,
    /// A sector image written through this gw format (gw verifies each track).
    Format(String),
    /// A sector image whose format isn't known: uses the one asked for the set.
    NeedsFormat,
}

/// One image in a batch write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchWriteFile {
    pub path: PathBuf,
    pub plan: WritePlan,
    /// Ticked to be written.
    pub chosen: bool,
}

/// How one disk of a batch write went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchWriteResult {
    pub ok: bool,
    pub detail: String,
}

/// A batch write in progress: the images to write, in order, one disk each.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchWrite {
    pub dir: PathBuf,
    /// The ticked images, in write order.
    pub files: Vec<BatchWriteFile>,
    /// Index into `files` of the disk to write next.
    pub next: usize,
    /// Latest result per file (same indices as `files`).
    pub results: Vec<Option<BatchWriteResult>>,
    pub stopped: bool,
    /// The format for images with none catalogued, asked once for the set.
    pub fallback_format: Option<String>,
}

impl BatchWrite {
    pub fn finished(&self) -> bool {
        self.stopped || self.next >= self.files.len()
    }

    /// Record the current disk's result; move on when it worked (or skipped).
    fn record(&mut self, ok: bool, detail: String, advance: bool) {
        if let Some(slot) = self.results.get_mut(self.next) {
            *slot = Some(BatchWriteResult { ok, detail });
        }
        if advance {
            self.next += 1;
        }
    }
}

/// Order file names the way people count: `disk2` before `disk10`.
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    fn chunks(s: &str) -> Vec<(bool, String)> {
        let mut out: Vec<(bool, String)> = Vec::new();
        for c in s.chars() {
            let digit = c.is_ascii_digit();
            match out.last_mut() {
                Some((d, run)) if *d == digit => run.push(c),
                _ => out.push((digit, c.to_string())),
            }
        }
        out
    }
    let (ca, cb) = (chunks(a), chunks(b));
    for ((da, ra), (db, rb)) in ca.iter().zip(cb.iter()) {
        let ord = if *da && *db {
            let (ta, tb) = (ra.trim_start_matches('0'), rb.trim_start_matches('0'));
            ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb))
        } else {
            ra.to_lowercase().cmp(&rb.to_lowercase())
        };
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
    }
    ca.len().cmp(&cb.len())
}

/// `<name>-disk<n>.<ext>` in `dir`, never overwriting: an existing file gets a
/// ` (2)`, ` (3)`… suffix, since a batch into a folder that already holds a set
/// must not destroy the earlier reads.
pub fn batch_file_path(dir: &Path, name: &str, disk: u32, ext: &str) -> PathBuf {
    let stem = format!("{}-disk{disk}", name.trim().replace(['/', '\\'], "_"));
    let first = dir.join(format!("{stem}.{ext}"));
    if !first.exists() {
        return first;
    }
    (2..1000)
        .map(|n| dir.join(format!("{stem} ({n}).{ext}")))
        .find(|p| !p.exists())
        .unwrap_or(first)
}

/// What the host file browser is picking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileBrowseMode {
    /// Choose a file to insert into an image.
    InsertFile,
    /// Choose a directory (for the storage-folder setting).
    PickDir,
}

/// Which wizard the shared format/drive pickers are currently serving.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flow {
    Read,
    Write,
    /// Choosing a `gw` disk format so a flux master can be decoded for browsing.
    Decode,
    /// Choosing a `gw` disk format to decode a flux master into a *permanent*
    /// sector image saved in the library (the "convert" action).
    Convert,
    /// "Identify disk format": a scan read (`ibm.scan`) whose result is the
    /// disk's geometry + matching formats, not a catalogued image.
    Identify,
    /// "Test disk media": a format chosen only to exercise the disk.
    DiskTest,
}

/// Which pane of the two-pane image browser has focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Files,
    Clip,
}

/// A file staged in the cross-image copy clipboard (an extracted temp file).
#[derive(Debug, Clone)]
pub struct ClipItem {
    pub name: String,
    pub path: PathBuf,
}

/// A row in the folder-aware Library view.
#[derive(Debug, Clone)]
pub enum LibRow {
    /// `..` — go up a folder.
    Parent,
    /// A sub-folder in the current directory.
    Folder(String),
    /// A catalogued media file (by catalog id) in the current directory.
    File(i64),
}

pub struct App {
    pub core: Core,
    pub screen: Screen,
    pub theme: Theme,
    pub notice: Option<String>,
    should_quit: bool,
    flow: Flow,

    pub settings_index: usize,
    pub settings_editing: bool,
    pub storage_input: TextInput,
    /// Text being typed for the drive-diagnostic command (Settings row 4).
    pub diag_input: TextInput,
    pub tune_index: usize,
    pub tune_values: Vec<u32>,
    /// Name being typed when saving the current timings as a profile.
    pub tuning_name_input: TextInput,
    /// Selected row in the recall-profile picker (0 = "Default (factory)").
    pub tuning_profile_index: usize,

    pub menu_index: usize,

    pub library: Vec<MediaItem>,
    pub lib_state: ListState,
    pub lib_filter: String,
    pub lib_filtering: bool,
    pub lib_subpath: PathBuf,
    pub rename_input: TextInput,
    /// Folder-move picker state: candidate destination folders, the (scrolling)
    /// cursor, and the (id, old path, file name) of the item being moved.
    pub move_targets: Vec<PathBuf>,
    /// The new-folder prompt was opened from the move picker's "new folder…"
    /// row: on create, move the pending file into it; on Esc, return there.
    move_then_create: bool,
    pub move_state: ListState,
    move_item: Option<(i64, String, String)>,
    /// The folder level the move picker is showing (row 0 of `move_targets` is
    /// this folder itself; the rest are its sub-folders).
    pub move_dir: PathBuf,
    /// Per row of `move_targets`: does that folder have sub-folders to open (→)?
    pub move_has_children: Vec<bool>,
    /// What the folder picker is for (moving a file, or a batch read's folder).
    pub move_purpose: MovePurpose,
    /// Batch read set-up form: name, disk count, folder, and the selected row.
    pub batch_name_input: TextInput,
    pub batch_count: u32,
    pub batch_dir: PathBuf,
    pub batch_row: usize,
    /// The last key on the disk-count row was a digit (so a second digit makes
    /// a two-digit count instead of replacing it).
    batch_count_typing: bool,
    /// Disk media test: the highlighted media row, the chosen type's label and
    /// layout, and the running (or finished) test.
    pub test_media_index: usize,
    pub test_media_label: String,
    pub test_geom: Option<gwm_core::disk_test::Geometry>,
    pub test_job: Option<DiskTestJob>,
    /// Conditioning: its round limit (set on the confirm screen) and the job.
    pub condition_rounds: u32,
    pub condition_job: Option<ConditionJob>,
    /// "Repair a disk": the media pick and confirmation lead straight into the
    /// write → verify → flip-bits repair loop over the whole disk (no test).
    pub repair_mode: bool,
    /// Repair: AC-erase the tracks before each write (toggled with `e`).
    pub condition_erase: bool,
    /// Batch write: the folder's images (with ticks) while choosing, the
    /// highlighted row, and the run once started.
    pub bwrite_files: Vec<BatchWriteFile>,
    pub bwrite_index: usize,
    pub bwrite_state: ListState,
    pub bwrite_dir: PathBuf,
    pub bwrite: Option<BatchWrite>,
    /// The batch read under way, if any. `Some` routes the Read flow's end
    /// through the between-disks prompt instead of the single-read result.
    pub batch: Option<BatchRead>,
    pub notes_input: TextInput,
    notes_id: i64,
    pub folder_input: TextInput,
    pub delete_file: bool,
    pub verify_results: HashMap<i64, Integrity>,

    pub formats: Vec<String>,
    pub format_filter: String,
    pub format_state: ListState,
    /// When editing the selected format's label, the in-progress text (and the
    /// format id it applies to). `None` = not editing.
    pub format_editing: Option<(String, TextInput)>,

    pub drive_index: usize,
    pub name_input: TextInput,
    pub read_hard_sectors: bool,
    /// Capture the raw flux stream (`.scp`) instead of a decoded sector image.
    pub read_raw_flux: bool,
    /// Read-options screen: selected row, start/end cylinder overrides (`None` =
    /// format default), and double-step for a 48 TPI disk in a 96 TPI drive.
    pub read_opt_row: usize,
    pub read_track_start: Option<u32>,
    pub read_track_end: Option<u32>,
    pub read_double_step: bool,

    pub chosen_format: String,
    pub chosen_drive: String,

    pub read_job: Option<ReadJob>,
    /// TI-99 physical read/write job (HFE pipeline), and its outcome.
    pub ti99_job: Option<Ti99Job>,
    pub ti99_outcome: Option<Result<String, String>>,
    /// Background `gw rpm` measurement, and the last reading shown next to the
    /// "Test drive RPM" menu item (kept after the job clears).
    pub rpm_job: Option<RpmJob>,
    /// Background library indexing (importing files from the store folder). Runs
    /// off-thread so a big folder can't freeze the UI.
    pub index_job: Option<IndexJob>,
    /// Background poller that senses a thumb drive being plugged in. Started once
    /// and polled every tick; drives present at launch are the baseline.
    usb_watch: Option<UsbWatchJob>,
    /// Newly-arrived removable drives waiting for the "add to library?" prompt
    /// (queued so several plugged in at once are handled one at a time).
    usb_queue: Vec<UsbArrival>,
    /// The arrival currently shown on the `UsbDetected` prompt.
    pub usb_pending: Option<UsbArrival>,
    /// A running copy-a-drive's-images-into-the-library operation (with progress).
    pub usb_import: Option<UsbImportJob>,
    /// Read-back check after an exact-copy write (gw can't verify raw playback).
    pub verify_job: Option<VerifyJob>,
    /// Its result for the Done screen: (all good?, plain-English line).
    pub verify_result: Option<(bool, String)>,
    /// An exact copy of a sector container written through a definition gw
    /// synthesized for it (the file passed as `--diskdefs`); `None` = normal.
    write_diskdefs: Option<PathBuf>,
    /// Something the user should know about this write, shown on Done (e.g.
    /// sectors the HFE fallback could not reproduce).
    pub write_note: Option<String>,
    /// The screen to return to after the USB prompt is dismissed.
    usb_return: Screen,
    /// A running flux → sector-image conversion (with progress).
    pub convert_job: Option<ConvertJob>,
    /// The pending output + catalog details for the running convert, applied when
    /// it finishes.
    pub convert_out: PathBuf,
    convert_format: String,
    pub convert_from: String,
    convert_fs_driver: Option<String>,
    /// IPF import chooser selection (0 = flux master .hfe, 1 = decoded .adf).
    pub ipf_index: usize,
    /// "Identify disk format" result: the geometry the scan observed, the gw
    /// formats matching it (exact first), the highlighted one, and gw's
    /// found/total/percent summary for display.
    pub identify_obs: Option<gwm_core::identify::Observed>,
    pub identify_cands: Vec<gwm_core::identify::Candidate>,
    pub identify_index: usize,
    pub identify_summary: Option<(u32, u32, u32)>,
    /// "Custom disk formats": the user's formats as listed, the highlighted row,
    /// and a name armed for a two-press delete.
    pub custom_formats: Vec<gwm_core::custom_formats::CustomFormat>,
    pub custom_index: usize,
    custom_pending_delete: Option<String>,
    /// The new-format form: highlighted row, the two text fields, the geometry
    /// numbers, where Esc returns to, and whether saving should go straight into
    /// a read (the Identify → custom segue).
    pub cf_row: usize,
    pub cf_name: TextInput,
    pub cf_desc: TextInput,
    pub cf_cyls: u32,
    pub cf_heads: u32,
    pub cf_mfm: bool,
    pub cf_secs: u32,
    pub cf_bps: u32,
    pub cf_interleave: u32,
    pub cf_id: u32,
    pub cf_rate: u32,
    cf_return: Screen,
    cf_then_read: bool,
    /// Startup check for a newer release (runs once, in the background).
    update_check: Option<UpdateCheckJob>,
    /// A newer release than the running one, once the check confirms it.
    pub update_info: Option<gwm_core::update::UpdateInfo>,
    /// A running download+install of the update.
    update_apply: Option<UpdateApplyJob>,
    /// Set once an update has been installed: the user must restart to apply it.
    pub update_restart_pending: bool,
    pub rpm_result: Option<String>,
    /// The live drive diagnostic: the running session, the options it will be
    /// (or was) started with, and the selected row on the options screen.
    /// `diag_supported` caches whether the configured command can do it at
    /// all, probed once at startup so the menu can say so up front rather
    /// than failing after the user commits.
    pub diag_job: Option<DiagJob>,
    pub diag_opts: gwm_core::diag::DiagOptions,
    pub diag_opt_row: usize,
    pub diag_supported: bool,
    /// A running (or finished) surface scan, and where its map was written.
    pub scan_job: Option<ScanJob>,
    pub scan_map_path: Option<std::path::PathBuf>,
    /// Exaggeration applied to measured angles in the last map, so the screen
    /// can say so rather than implying the picture is to scale.
    pub scan_angle_gain: Option<f64>,
    pub read_outcome: Option<Result<String, String>>,

    pub write_state: ListState,
    /// Current folder within the store while picking a write source (independent
    /// of the Library screen's own `lib_subpath`).
    pub write_subpath: PathBuf,
    /// Selected option on the flux-write-mode chooser (0 = raw, 1 = re-encode).
    pub write_flux_index: usize,
    pub write_erase: bool,
    chosen_source: PathBuf,
    pub chosen_source_name: String,
    pub write_job: Option<WriteJob>,
    pub write_outcome: Option<Result<String, String>>,

    pub driver_items: Vec<FsKind>,
    /// Whether each `driver_items` entry's tool is installed — cached when the
    /// picker opens so rendering doesn't re-probe PATH every frame.
    pub driver_available: Vec<bool>,
    pub driver_index: usize,
    pick_mode: PickMode,
    pub option_items: Vec<CreateOption>,
    /// When editing an fs-format label: (composite key `driver:id`, built-in
    /// fallback label, in-progress text). `None` = not editing.
    pub option_editing: Option<(String, String, TextInput)>,
    pub create_input: TextInput,
    pub browse_image: PathBuf,
    pub browse_driver: FsKind,
    pub browse_format: String,
    /// When browsing a *flux master* (`.hfe`/`.scp`), the path of that master —
    /// `browse_image` is then a decoded working image and every edit is
    /// re-encoded back into this master. `None` for ordinary sector images.
    pub browse_master: Option<PathBuf>,
    /// The `gw` disk format used for the flux-master round-trip convert.
    browse_master_format: String,
    pub create_driver: FsKind,
    pub create_option: String,
    browse_id: i64,
    pub browse_entries: Vec<FileEntry>,
    /// Names of files in the current image that have a stored pristine original.
    pub browse_originals: HashSet<String>,
    pub browse_state: ListState,
    pub browse_usage: Option<FsUsage>,
    pub browse_focus: Focus,
    pub path_input: TextInput,
    pub file_browser: Option<FileBrowser>,
    file_browse_mode: FileBrowseMode,
    host_dir: PathBuf,

    pub clipboard: Vec<ClipItem>,
    pub clip_state: ListState,
    clip_seq: u64,

    pub hex_data: Vec<u8>,
    pub hex_offset: usize,
    pub hex_title: String,
    hex_return: Screen,
    /// Cursor byte index and which nibble (false = high, true = low) while editing.
    pub hex_cursor: usize,
    pub hex_nibble: bool,
    /// Cursor is in the ASCII column (Tab toggles); type printable chars to edit.
    pub hex_ascii: bool,
    /// True once the user has entered overtype/edit mode.
    pub hex_edit: bool,
    /// Unsaved edits pending.
    pub hex_dirty: bool,
    /// Rows the viewer last rendered — used to keep the cursor on-screen.
    pub hex_rows: usize,
    /// The file-in-image being edited (write-back target); `None` = read-only.
    hex_entry: Option<FileEntry>,
    /// The extracted temp file the edited bytes are written back through.
    hex_temp: PathBuf,
    /// Armed after a first Esc with unsaved changes (second Esc discards).
    hex_confirm_discard: bool,

    // --- text editor (format-preserving; parallel to the hex cluster) ---
    /// Editable buffer: logical lines as `char` vectors (cursor col is a char index).
    pub text_lines: Vec<Vec<char>>,
    /// Line ending + trailing-newline state carried from open, re-applied on save.
    pub text_eol: gwm_core::textedit::Eol,
    text_trailing: bool,
    /// Filesystem the file lives in — picks the text codec (v1: always raw/Latin-1).
    text_fs: FsKind,
    pub text_title: String,
    text_return: Screen,
    pub text_row: usize,
    pub text_col: usize,
    /// Top visible logical line (scroll), and rows the editor last rendered.
    pub text_scroll: usize,
    pub text_rows: usize,
    pub text_dirty: bool,
    /// True for a derived, non-editable view (e.g. a detokenised BASIC listing):
    /// navigation only, no edits or save.
    pub text_readonly: bool,
    /// The file-in-image being edited (write-back target).
    text_entry: Option<FileEntry>,
    /// The extracted temp file the edited bytes are written back through.
    text_temp: PathBuf,
    /// Armed after a first Esc with unsaved changes (second Esc discards).
    text_confirm_discard: bool,

    // --- Send to Gotek ---
    /// The image being sent (catalog id, path, display name) and its gw format.
    gotek_id: i64,
    gotek_source: PathBuf,
    pub gotek_name: String,
    gotek_disk_format: Option<String>,
    /// The chosen output format and the format-picker cursor.
    pub gotek_format: GotekFormat,
    pub gotek_format_index: usize,
    /// Detected removable drives and the drive-picker cursor.
    pub gotek_drives: Vec<UsbDrive>,
    pub gotek_drive_index: usize,
    /// Editable output filename for the file written to the Gotek drive.
    pub gotek_name_input: TextInput,
    gotek_job: Option<GotekJob>,
    /// Result of the last send (`Ok(dest)` / `Err(msg)`), shown on the done screen.
    pub gotek_outcome: Option<Result<String, String>>,

    pub tools_index: usize,
    pub tool_status: Vec<bool>,
    /// Per-tool installed version / update state (parallel to `TOOLS`), filled in
    /// off the render thread by [`VersionJob`].
    pub tool_versions: Vec<VersionState>,
    version_job: Option<VersionJob>,
    pub install_job: Option<InstallJob>,
    install_return: Screen,
    /// A shell command to run interactively (suspending the TUI) next frame.
    run_interactive: Option<String>,
    /// Index of the tool whose install command is running, so we can tell whether
    /// it actually landed once the command returns.
    installing_tool: Option<usize>,
    /// A tool install awaiting the user's confirmation: (tool index, command).
    /// Nothing runs until they agree on the ToolConfirm screen.
    pub tool_confirm: Option<(usize, String)>,

    // --- archive.org import ---------------------------------------------
    pub archive_query: TextInput,
    pub archive_hits: Vec<SearchHit>,
    pub archive_hits_state: ListState,
    /// Importable-image count per hit (parallel to `archive_hits`), filled in
    /// by [`CountJob`] in the background so empty items are flagged up front.
    pub archive_counts: Vec<CountState>,
    count_job: Option<CountJob>,
    pub archive_files: Vec<RemoteFile>,
    pub archive_files_state: ListState,
    /// The item whose files are being shown (title, for the header).
    pub archive_item_title: String,
    net_job: Option<NetJob>,
    /// Which screen the finished [`NetJob`] should route to.
    net_target: Screen,
    pub download_job: Option<DownloadJob>,
}

impl App {
    pub fn new(core: Core) -> Self {
        let theme = theme::by_name(&core.settings.theme);
        // Probed once here rather than per-visit: it spawns `gw diag --help`,
        // which is cheap but not free, and the answer can't change while we run.
        let diag_supported = gwm_core::diag::probe(&diag_command(&core));
        let diag_drive = core.settings.default_drive.clone();
        // A settings.toml that failed to parse is the one startup problem the
        // person caused and can fix; say so before they wonder why an edit was
        // "ignored".
        let notice = core.settings_problem.clone();
        Self {
            core,
            screen: Screen::Menu,
            theme,
            notice,
            should_quit: false,
            flow: Flow::Read,
            settings_index: 0,
            settings_editing: false,
            storage_input: TextInput::new(),
            diag_input: TextInput::new(),
            tune_index: 0,
            tune_values: Vec::new(),
            tuning_name_input: TextInput::new(),
            tuning_profile_index: 0,
            menu_index: 0,
            library: Vec::new(),
            lib_state: ListState::default(),
            lib_filter: String::new(),
            lib_filtering: false,
            lib_subpath: PathBuf::new(),
            rename_input: TextInput::new(),
            move_targets: Vec::new(),
            move_then_create: false,
            move_state: ListState::default(),
            move_item: None,
            move_dir: PathBuf::new(),
            move_has_children: Vec::new(),
            move_purpose: MovePurpose::MoveFile,
            batch_name_input: TextInput::new(),
            batch_count: 2,
            batch_dir: PathBuf::new(),
            batch_row: 0,
            batch_count_typing: false,
            batch: None,
            bwrite_files: Vec::new(),
            bwrite_index: 0,
            bwrite_state: ListState::default(),
            bwrite_dir: PathBuf::new(),
            bwrite: None,
            test_media_index: 0,
            test_media_label: String::new(),
            test_geom: None,
            test_job: None,
            condition_rounds: 20,
            condition_job: None,
            repair_mode: false,
            condition_erase: true,
            notes_input: TextInput::new(),
            notes_id: 0,
            folder_input: TextInput::new(),
            delete_file: false,
            verify_results: HashMap::new(),
            formats: Vec::new(),
            format_filter: String::new(),
            format_state: ListState::default(),
            format_editing: None,
            drive_index: 0,
            name_input: TextInput::new(),
            read_hard_sectors: false,
            read_raw_flux: false,
            read_opt_row: 0,
            read_track_start: None,
            read_track_end: None,
            read_double_step: false,
            chosen_format: String::new(),
            chosen_drive: String::new(),
            read_job: None,
            ti99_job: None,
            ti99_outcome: None,
            rpm_job: None,
            index_job: None,
            usb_watch: None,
            usb_queue: Vec::new(),
            usb_pending: None,
            usb_import: None,
            verify_job: None,
            verify_result: None,
            write_diskdefs: None,
            write_note: None,
            usb_return: Screen::Menu,
            convert_job: None,
            convert_out: PathBuf::new(),
            convert_format: String::new(),
            convert_from: String::new(),
            convert_fs_driver: None,
            ipf_index: 0,
            identify_obs: None,
            identify_cands: Vec::new(),
            identify_index: 0,
            identify_summary: None,
            custom_formats: Vec::new(),
            custom_index: 0,
            custom_pending_delete: None,
            cf_row: 0,
            cf_name: TextInput::new(),
            cf_desc: TextInput::new(),
            cf_cyls: 40,
            cf_heads: 1,
            cf_mfm: true,
            cf_secs: 9,
            cf_bps: 512,
            cf_interleave: 1,
            cf_id: 1,
            cf_rate: 250,
            cf_return: Screen::Menu,
            cf_then_read: false,
            update_check: Some(UpdateCheckJob::start()),
            update_info: None,
            update_apply: None,
            update_restart_pending: false,
            rpm_result: None,
            diag_job: None,
            diag_opts: gwm_core::diag::DiagOptions {
                drive: diag_drive,
                ..Default::default()
            },
            diag_opt_row: 0,
            diag_supported,
            scan_job: None,
            scan_map_path: None,
            scan_angle_gain: None,
            read_outcome: None,
            write_state: ListState::default(),
            write_subpath: PathBuf::new(),
            write_flux_index: 0,
            write_erase: false,
            chosen_source: PathBuf::new(),
            chosen_source_name: String::new(),
            write_job: None,
            write_outcome: None,
            driver_items: Vec::new(),
            driver_available: Vec::new(),
            driver_index: 0,
            pick_mode: PickMode::Browse,
            option_items: Vec::new(),
            option_editing: None,
            create_input: TextInput::new(),
            browse_image: PathBuf::new(),
            browse_driver: FsKind::Cpm,
            browse_format: String::new(),
            browse_master: None,
            browse_master_format: String::new(),
            create_driver: FsKind::Cpm,
            create_option: String::new(),
            browse_id: 0,
            browse_entries: Vec::new(),
            browse_originals: HashSet::new(),
            browse_state: ListState::default(),
            browse_usage: None,
            browse_focus: Focus::Files,
            path_input: TextInput::new(),
            file_browser: None,
            file_browse_mode: FileBrowseMode::InsertFile,
            host_dir: std::env::var("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|_| PathBuf::from("/")),
            clipboard: Vec::new(),
            clip_state: ListState::default(),
            clip_seq: 0,
            hex_data: Vec::new(),
            hex_offset: 0,
            hex_title: String::new(),
            hex_return: Screen::Library,
            hex_cursor: 0,
            hex_nibble: false,
            hex_ascii: false,
            hex_edit: false,
            hex_dirty: false,
            hex_rows: 16,
            hex_entry: None,
            hex_temp: PathBuf::new(),
            hex_confirm_discard: false,

            text_lines: Vec::new(),
            text_eol: gwm_core::textedit::Eol::Lf,
            text_trailing: false,
            text_fs: FsKind::Cpm,
            text_title: String::new(),
            text_return: Screen::Browse,
            text_row: 0,
            text_col: 0,
            text_scroll: 0,
            text_rows: 0,
            text_dirty: false,
            text_readonly: false,
            text_entry: None,
            text_temp: PathBuf::new(),
            text_confirm_discard: false,
            gotek_id: 0,
            gotek_source: PathBuf::new(),
            gotek_name: String::new(),
            gotek_disk_format: None,
            gotek_format: GotekFormat::Hfe,
            gotek_format_index: 0,
            gotek_drives: Vec::new(),
            gotek_drive_index: 0,
            gotek_name_input: TextInput::new(),
            gotek_job: None,
            gotek_outcome: None,

            tools_index: 0,
            tool_status: Vec::new(),
            tool_versions: Vec::new(),
            version_job: None,
            install_job: None,
            install_return: Screen::Tools,
            run_interactive: None,
            installing_tool: None,
            tool_confirm: None,
            archive_query: TextInput::new(),
            archive_hits: Vec::new(),
            archive_hits_state: ListState::default(),
            archive_files: Vec::new(),
            archive_files_state: ListState::default(),
            archive_item_title: String::new(),
            archive_counts: Vec::new(),
            count_job: None,
            net_job: None,
            net_target: Screen::ArchiveResults,
            download_job: None,
        }
    }

    pub fn run(mut self, terminal: &mut DefaultTerminal) -> Result<()> {
        self.reload_library()?;
        // Start sensing thumb drives (drives already mounted are the baseline).
        self.usb_watch = Some(UsbWatchJob::start());
        let tick = Duration::from_millis(80);
        while !self.should_quit {
            terminal.draw(|frame| crate::ui::render(&mut self, frame))?;

            match self.screen {
                Screen::Reading => {
                    if self.read_job.as_mut().map(ReadJob::pump).unwrap_or(false) {
                        self.finalize_read();
                    }
                }
                Screen::Ti99Transfer => {
                    if self.ti99_job.as_mut().map(Ti99Job::pump).unwrap_or(false) {
                        self.finalize_ti99();
                    }
                }
                Screen::Testing => {
                    if self.test_job.as_mut().map(DiskTestJob::pump).unwrap_or(false) {
                        self.test_finished();
                    }
                }
                Screen::Conditioning => {
                    if self.condition_job.as_mut().map(ConditionJob::pump).unwrap_or(false) {
                        self.screen = Screen::ConditionDone;
                    }
                }
                Screen::Writing => {
                    if self.write_job.as_mut().map(WriteJob::pump).unwrap_or(false) {
                        self.finalize_write();
                    }
                }
                Screen::Verifying => {
                    if self.verify_job.as_mut().map(VerifyJob::pump).unwrap_or(false) {
                        self.finalize_verify();
                    }
                }
                Screen::Converting => {
                    if self.convert_job.as_mut().map(ConvertJob::pump).unwrap_or(false) {
                        self.finalize_convert();
                    }
                }
                // The diagnostic streams readings for as long as the screen is
                // up; pump() just absorbs whatever arrived since the last frame.
                Screen::Diag => {
                    if let Some(job) = self.diag_job.as_mut() {
                        job.pump();
                    }
                }
                Screen::Scanning => {
                    if self.scan_job.as_mut().map(ScanJob::pump).unwrap_or(false) {
                        self.finalize_scan();
                    }
                }
                Screen::Installing => {
                    if self.install_job.as_mut().map(InstallJob::pump).unwrap_or(false) {
                        self.refresh_tool_status();
                    }
                }
                Screen::ArchiveFetching => {
                    if self.net_job.as_mut().map(NetJob::pump).unwrap_or(false) {
                        self.finalize_net_fetch();
                    }
                }
                Screen::ArchiveDownloading => {
                    if self.download_job.as_mut().map(DownloadJob::pump).unwrap_or(false) {
                        self.finalize_download();
                    }
                }
                _ => {}
            }

            // Result image-counts fill in the background regardless of screen,
            // so browsing into an item and back doesn't restart the enrichment.
            if let Some(mut job) = self.count_job.take() {
                job.pump(&mut self.archive_counts);
                if !job.is_done() {
                    self.count_job = Some(job);
                }
            }

            // Tool versions fill in the background too (probing spawns the tools).
            if let Some(mut job) = self.version_job.take() {
                job.pump(&mut self.tool_versions);
                if !job.is_done() {
                    self.version_job = Some(job);
                }
            }

            // Library indexing runs in the background regardless of screen, so a
            // big storage folder never freezes the UI. Reload the view when it
            // finishes so the imported files appear.
            if let Some(mut job) = self.index_job.take() {
                job.pump();
                if job.done {
                    if job.error.is_none() {
                        let _ = self.reload_library();
                        if job.added > 0 {
                            self.notice = Some(format!("Indexed {} file(s).", job.added));
                        }
                    }
                    // else: leave `index_job` cleared; a failed scan is silent.
                } else {
                    self.index_job = Some(job);
                }
            }

            // The startup update-check lands in the background; stash the result
            // so the menu can show an "update available" badge.
            if let Some(mut job) = self.update_check.take() {
                if job.pump() {
                    self.update_info = job.result.take().flatten();
                } else {
                    self.update_check = Some(job);
                }
            }

            // A running self-update: on completion, drop the badge and ask for a
            // restart (or report why it failed).
            if let Some(mut job) = self.update_apply.take() {
                if job.pump() {
                    match job.result.take() {
                        Some(Ok(())) => {
                            let v = self
                                .update_info
                                .as_ref()
                                .map(|u| u.version.clone())
                                .unwrap_or_default();
                            self.update_info = None;
                            self.update_restart_pending = true;
                            self.notice =
                                Some(format!("Updated to {v} — restart lubeshop to apply."));
                        }
                        Some(Err(e)) => self.notice = Some(format!("Update failed: {e}")),
                        None => {}
                    }
                } else {
                    self.update_apply = Some(job);
                }
            }

            // A drive-RPM measurement completes in the background so the menu
            // stays responsive; fold its result into the menu note when it lands.
            if let Some(mut job) = self.rpm_job.take() {
                if job.pump() {
                    self.rpm_result = Some(match job.result {
                        Some(Ok(rpm)) => format!("{rpm:.1} RPM"),
                        Some(Err(e)) => format!("failed: {e}"),
                        None => "no reading".to_string(),
                    });
                } else {
                    self.rpm_job = Some(job);
                }
            }

            // A running "Send to Gotek" convert+copy.
            if let Some(mut job) = self.gotek_job.take() {
                if job.pump() {
                    self.gotek_outcome = Some(match &job.outcome {
                        Some(Ok(())) => Ok(job.dest.display().to_string()),
                        Some(Err(e)) => Err(e.clone()),
                        None => Err("no result".to_string()),
                    });
                    self.screen = Screen::GotekDone;
                } else {
                    self.gotek_job = Some(job);
                }
            }

            // Sense thumb drives being plugged in: queue any new arrivals, and
            // raise the "add to library?" prompt when we're on a safe screen.
            if let Some(mut watch) = self.usb_watch.take() {
                self.usb_queue.extend(watch.pump());
                self.usb_watch = Some(watch);
            }
            self.maybe_prompt_usb();

            // A running copy-a-drive's-images-into-the-library operation.
            if let Some(mut job) = self.usb_import.take() {
                if job.pump() {
                    self.finalize_usb_import(&job);
                } else {
                    self.usb_import = Some(job);
                }
            }

            // An interactive install command suspends the TUI, runs in the real
            // terminal (so the package manager can prompt), then resumes.
            if let Some(cmd) = self.run_interactive.take() {
                self.run_interactive_command(terminal, &cmd);
                continue;
            }

            if event::poll(tick)? {
                if let Event::Key(key) = event::read()? {
                    if key.kind == KeyEventKind::Press {
                        self.handle_key(key.code, key.modifiers);
                    }
                }
            }
        }
        Ok(())
    }

    fn reload_library(&mut self) -> Result<()> {
        self.library = self.core.catalog.list()?;
        self.lib_state
            .select(if self.library.is_empty() { None } else { Some(0) });
        Ok(())
    }

    /// Raise the "add this drive to your library?" prompt for the next queued
    /// arrival — but only on a safe, idle screen (never mid-read/write/convert/…)
    /// and only when nothing else is already prompting or importing.
    fn maybe_prompt_usb(&mut self) {
        if self.usb_pending.is_some() || self.usb_import.is_some() {
            return;
        }
        if !matches!(self.screen, Screen::Menu | Screen::Library) {
            return;
        }
        let lib = self.core.paths.library_dir.clone();
        while !self.usb_queue.is_empty() {
            let arrival = self.usb_queue.remove(0);
            // Skip a drive already unplugged before we got here, or one that IS the
            // library store (nothing to import in either case).
            if !arrival.drive.mount.exists() || lib.starts_with(&arrival.drive.mount) {
                continue;
            }
            self.usb_return = self.screen;
            self.usb_pending = Some(arrival);
            self.screen = Screen::UsbDetected;
            return;
        }
    }

    fn on_usb_detected_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => self.start_usb_import(),
            KeyCode::Char('n')
            | KeyCode::Char('N')
            | KeyCode::Esc
            | KeyCode::Backspace
            | KeyCode::Char('q') => {
                self.usb_pending = None;
                self.screen = self.usb_return;
            }
            _ => {}
        }
    }

    /// Copy the pending drive's images into a store subfolder named after the drive,
    /// then catalogue them — off-thread with a progress bar (`UsbImporting`).
    fn start_usb_import(&mut self) {
        let Some(arrival) = self.usb_pending.take() else {
            return;
        };
        let src = arrival.drive.mount.clone();
        // A subfolder named after the drive keeps its images grouped and makes
        // re-importing the same stick idempotent (same destination paths).
        let raw = if !arrival.drive.label.is_empty() {
            arrival.drive.label.clone()
        } else {
            src.file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "USB Import".to_string())
        };
        let dest = self.core.paths.library_dir.join(safe_host_name(&raw));
        self.usb_import = Some(UsbImportJob::start(
            self.core.paths.db_path.clone(),
            src,
            dest,
        ));
        self.screen = Screen::UsbImporting;
    }

    /// A finished USB import: refresh the library and report the outcome.
    fn finalize_usb_import(&mut self, job: &UsbImportJob) {
        self.screen = Screen::Library;
        if let Some(err) = &job.error {
            self.notice = Some(format!("Could not import from the drive: {err}"));
            return;
        }
        let _ = self.reload_library();
        self.notice = Some(if job.added > 0 {
            format!("Imported {} image(s) from the drive.", job.added)
        } else {
            "Those images are already in your library.".to_string()
        });
    }

    /// Leave the TUI, run a command in the real terminal (so it can prompt for
    /// sudo / review a PKGBUILD), wait for the user, then resume.
    fn run_interactive_command(&mut self, terminal: &mut DefaultTerminal, cmd: &str) {
        use std::io::Write;
        ratatui::restore();
        let mut out = std::io::stdout();
        let _ = writeln!(out, "\n\x1b[1;36m== The Lube Shop ==\x1b[0m running:\n  {cmd}\n");
        let _ = out.flush();

        #[cfg(windows)]
        let _ = std::process::Command::new("cmd").arg("/c").arg(cmd).status();
        #[cfg(not(windows))]
        let _ = std::process::Command::new("sh").arg("-c").arg(cmd).status();

        let _ = writeln!(out, "\n\x1b[1m== Finished. Press Enter to return to The Lube Shop. ==\x1b[0m");
        let _ = out.flush();
        let mut buf = String::new();
        let _ = std::io::stdin().read_line(&mut buf);

        *terminal = ratatui::init();
        // An installer may have appended the tool's dir to the persisted PATH
        // (winget does this for VICE) without updating this running process —
        // pull those entries in so the check below actually finds the new tool.
        gwm_core::tools::refresh_path_from_registry();
        // A folder-style bundle (e.g. gw) just created a new subdir under our bin
        // dir; re-scan so it's on this process's PATH before the check below.
        gwm_core::tools::ensure_user_path();
        self.refresh_tool_status();
        self.screen = Screen::Tools;

        // If the command ran but the tool still isn't on PATH, the package likely
        // doesn't exist for this distro (e.g. Debian dropped `vice`). Point the
        // user at the tool's homepage instead of leaving them with a raw error.
        if let Some(i) = self.installing_tool.take() {
            if !self.tool_status.get(i).copied().unwrap_or(false) {
                let tool = gwm_core::tools::TOOLS[i];
                self.notice = Some(format!(
                    "{} still isn't installed — it may not be packaged for your system. Get it from: {}",
                    tool.label, tool.homepage
                ));
            }
        }
    }

    /// Open the Library, kicking off a background import of any new files dropped
    /// into the storage folder so hand-placed images show up — without blocking on
    /// a big folder (see [`start_indexing`](Self::start_indexing)).
    fn enter_library(&mut self) {
        self.start_indexing();
        self.lib_filter.clear();
        self.lib_filtering = false;
        let _ = self.reload_library();
        self.screen = Screen::Library;
    }

    /// Begin a background scan of the store folder for new files, unless one is
    /// already running. The UI stays responsive; the library refreshes when it
    /// finishes. Cheap after the first run (already-catalogued paths are skipped).
    fn start_indexing(&mut self) {
        if self.index_job.is_none() {
            self.index_job = Some(IndexJob::start(
                self.core.paths.db_path.clone(),
                self.core.paths.library_dir.clone(),
            ));
        }
    }

    /// A one-line "indexing…" status while a background scan runs (else `None`).
    pub fn indexing_note(&self) -> Option<String> {
        self.index_job
            .as_ref()
            .map(|j| format!("indexing… {} file(s)", j.added))
    }

    /// The effective label for a format: the user's override if set, else the
    /// generated best-guess description.
    pub fn format_label(&self, fmt: &str) -> String {
        self.core
            .settings
            .format_labels
            .get(fmt)
            .cloned()
            .unwrap_or_else(|| formats::describe_format(fmt))
    }

    pub fn filtered_formats(&self) -> Vec<&str> {
        let needle = self.format_filter.to_lowercase();
        let recent = &self.core.settings.recent_formats;
        let mut matches: Vec<&str> = self
            .formats
            .iter()
            .filter(|f| {
                needle.is_empty()
                    || f.to_lowercase().contains(&needle)
                    || self.format_label(f).to_lowercase().contains(&needle)
            })
            .map(String::as_str)
            .collect();
        // Offer the TI-99 physical path in read/write (it isn't a gw format, and
        // can't decode a flux master, so not in the Decode flow). Insert it at its
        // *alphabetical* spot so, when it isn't recent, it sits in order like any
        // other format (the recency sort below still floats it up if recently
        // used). `matches` is alphabetical here, so partition_point places it.
        if !matches!(self.flow, Flow::Decode | Flow::Convert) {
            let n = needle.as_str();
            if n.is_empty() || "ti99".contains(n) || "ti-99".contains(n) {
                let pos = matches.partition_point(|f| *f < formats::TI99);
                matches.insert(pos, formats::TI99);
            }
        }
        // Float recently-used formats to the top, most-recent first. Everything
        // else keeps its alphabetical order — so a format that falls off the end
        // of the recents returns to its place. Stable sort preserves that order.
        matches.sort_by_key(|f| {
            recent
                .iter()
                .position(|r| r == f)
                .map(|i| i as i64)
                .unwrap_or(i64::MAX)
        });
        matches
    }

    pub fn is_recent_format(&self, fmt: &str) -> bool {
        self.core.settings.recent_formats.iter().any(|f| f == fmt)
    }

    fn record_recent_format(&mut self, fmt: &str) {
        let recents = &mut self.core.settings.recent_formats;
        recents.retain(|f| f != fmt);
        recents.insert(0, fmt.to_string());
        recents.truncate(5); // keep the last 5 used at the top of the picker
        let _ = self.core.save_settings();
    }

    // --- input routing ---------------------------------------------------

    #[cfg(test)]
    pub fn test_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        self.handle_key(code, mods);
    }

    fn handle_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        if mods.contains(KeyModifiers::CONTROL) && code == KeyCode::Char('c') {
            self.should_quit = true;
            return;
        }
        // A notice is transient: the next keypress dismisses it (a handler below
        // may then set a fresh one, which survives until the following key).
        self.notice = None;
        match self.screen {
            Screen::Menu => self.on_menu_key(code),
            Screen::Library => self.on_library_key(code, mods),
            Screen::LibraryConfirmDelete => self.on_library_delete_key(code),
            Screen::LibraryRename => self.on_library_rename_key(code, mods),
            Screen::LibraryMove => self.on_library_move_key(code),
            Screen::EditNotes => self.on_edit_notes_key(code, mods),
            Screen::NewFolder => self.on_new_folder_key(code, mods),
            Screen::FormatPicker => self.on_format_key(code, mods),
            Screen::DrivePicker => self.on_drive_key(code),
            Screen::NameInput => self.on_name_key(code, mods),
            Screen::ReadOptions => self.on_read_options_key(code),
            Screen::BatchSetup => self.on_batch_setup_key(code, mods),
            Screen::BatchWriteSelect => self.on_bwrite_select_key(code),
            Screen::BatchWritePrompt => self.on_bwrite_prompt_key(code),
            Screen::TestMedia => self.on_test_media_key(code),
            Screen::TestConfirm => self.on_test_confirm_key(code),
            Screen::Testing => self.on_testing_key(code),
            Screen::TestDone => self.on_test_done_key(code),
            Screen::ConditionConfirm => self.on_condition_confirm_key(code),
            Screen::Conditioning => self.on_conditioning_key(code),
            Screen::ConditionDone => self.on_condition_done_key(code),
            Screen::BatchPrompt => self.on_batch_prompt_key(code),
            Screen::WriteSource => self.on_write_source_key(code),
            Screen::WriteFluxMode => self.on_write_flux_mode_key(code),
            Screen::WriteConfirm => self.on_write_confirm_key(code),
            Screen::Reading => self.on_reading_key(code),
            Screen::DiagOptions => self.on_diag_options_key(code),
            Screen::Diag => self.on_diag_key(code),
            Screen::CleanOptions => self.on_clean_options_key(code),
            Screen::Scanning => self.on_scanning_key(code),
            Screen::Writing => {} // destructive — runs to completion; Ctrl+C quits
            Screen::Verifying => self.on_verifying_key(code),
            Screen::Converting => {} // runs to completion (quick, non-destructive)
            Screen::IpfChoice => self.on_ipf_choice_key(code),
            Screen::UsbDetected => self.on_usb_detected_key(code),
            Screen::UsbImporting => {} // runs to completion (copy + catalogue)
            Screen::IdentifyDone => self.on_identify_done_key(code),
            Screen::CustomFormats => self.on_custom_formats_key(code),
            Screen::CustomFormatForm => self.on_custom_form_key(code, mods),
            Screen::Ti99Transfer => {} // runs to completion
            Screen::Ti99Done => {
                if matches!(code, KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q')) {
                    self.ti99_job = None;
                    self.ti99_outcome = None;
                    self.screen = Screen::Menu;
                }
            }
            Screen::ReadDone | Screen::WriteDone => self.on_done_key(code),
            Screen::Settings => self.on_settings_key(code, mods),
            Screen::DriverPicker => self.on_driver_key(code),
            Screen::OptionPicker => self.on_option_key(code, mods),
            Screen::DriveTuning => self.on_drive_tuning_key(code),
            Screen::TuningSaveName => self.on_tuning_save_key(code, mods),
            Screen::TuningProfiles => self.on_tuning_profiles_key(code),
            Screen::Browse => self.on_browse_key(code),
            Screen::BrowseInput => self.on_browse_input_key(code, mods),
            Screen::BrowseConfirmDelete => self.on_browse_delete_key(code),
            Screen::FileBrowse => self.on_file_browse_key(code, mods),
            Screen::HexView => self.on_hex_key(code, mods),
            Screen::TextEdit => self.on_text_key(code, mods),
            Screen::GotekFormat => self.on_gotek_format_key(code),
            Screen::GotekDrive => self.on_gotek_drive_key(code),
            Screen::GotekName => self.on_gotek_name_key(code, mods),
            Screen::GotekSending => {}
            Screen::GotekDone => {
                if matches!(code, KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q')) {
                    self.screen = Screen::Library;
                }
            }
            Screen::NewImageName => self.on_new_image_key(code, mods),
            Screen::Tools => self.on_tools_key(code),
            Screen::ToolConfirm => self.on_tool_confirm_key(code),
            Screen::Installing => self.on_installing_key(code),
            Screen::ArchiveSearch => self.on_archive_search_key(code, mods),
            Screen::ArchiveFetching => self.on_archive_fetching_key(code),
            Screen::ArchiveResults => self.on_archive_results_key(code),
            Screen::ArchiveFiles => self.on_archive_files_key(code),
            Screen::ArchiveDownloading => {} // runs to completion; Ctrl+C quits
        }
    }

    // --- image browsing (cpmtools) --------------------------------------

    // --- Send to Gotek --------------------------------------------------

    fn start_gotek(&mut self) {
        let Some(it) = self.selected_file() else {
            return;
        };
        self.gotek_id = it.id;
        self.gotek_source = PathBuf::from(&it.path);
        self.gotek_name = item_file_name(&it);
        self.gotek_disk_format = it.format.clone();
        self.gotek_format_index = 0;
        self.gotek_format = GOTEK_FORMATS[0];
        self.screen = Screen::GotekFormat;
    }

    fn on_gotek_format_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Esc | KeyCode::Char('q') => self.screen = Screen::Library,
            KeyCode::Up | KeyCode::Char('k') => {
                self.gotek_format_index = self
                    .gotek_format_index
                    .checked_sub(1)
                    .unwrap_or(GOTEK_FORMATS.len() - 1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.gotek_format_index = (self.gotek_format_index + 1) % GOTEK_FORMATS.len();
            }
            KeyCode::Enter => {
                self.gotek_format = GOTEK_FORMATS[self.gotek_format_index];
                self.refresh_gotek_drives();
                self.gotek_drive_index = 0;
                self.screen = Screen::GotekDrive;
            }
            _ => {}
        }
    }

    fn refresh_gotek_drives(&mut self) {
        self.gotek_drives = gwm_core::usb::removable_drives();
        if self.gotek_drive_index >= self.gotek_drives.len() {
            self.gotek_drive_index = self.gotek_drives.len().saturating_sub(1);
        }
    }

    fn on_gotek_drive_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Esc | KeyCode::Char('q') => self.screen = Screen::GotekFormat,
            KeyCode::Char('r') => self.refresh_gotek_drives(),
            KeyCode::Up | KeyCode::Char('k') => {
                move_list_index(&mut self.gotek_drive_index, self.gotek_drives.len(), -1)
            }
            KeyCode::Down | KeyCode::Char('j') => {
                move_list_index(&mut self.gotek_drive_index, self.gotek_drives.len(), 1)
            }
            KeyCode::Enter => {
                if !self.gotek_drives.is_empty() {
                    // Let the user name the file before it's written.
                    self.gotek_name_input
                        .set(gotek_out_name(&self.gotek_name, self.gotek_format));
                    self.screen = Screen::GotekName;
                }
            }
            _ => {}
        }
    }

    fn on_gotek_name_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        match code {
            KeyCode::Esc => self.screen = Screen::GotekDrive,
            KeyCode::Enter => {
                let name = self.gotek_name_input.text().trim().replace(['/', '\\'], "_");
                if name.is_empty() {
                    self.notice = Some("Enter a filename.".to_string());
                    return;
                }
                self.start_gotek_send(&self.gotek_final_name(&name));
            }
            _ => edit_input(&mut self.gotek_name_input, code, mods),
        }
    }

    /// Ensure the chosen name carries the right extension for the format (HFE modes
    /// need `.hfe` so the Gotek recognises it; copy-as-is is left exactly as typed).
    fn gotek_final_name(&self, typed: &str) -> String {
        match self.gotek_format.extension() {
            Some(ext) if !typed.to_ascii_lowercase().ends_with(&format!(".{ext}")) => {
                format!("{typed}.{ext}")
            }
            _ => typed.to_string(),
        }
    }

    fn start_gotek_send(&mut self, out_name: &str) {
        let Some(drive) = self.gotek_drives.get(self.gotek_drive_index).cloned() else {
            return;
        };
        let format = self.gotek_format;
        let dest = drive.mount.join(out_name);
        let temp_dir = self.clip_dir();
        let _ = std::fs::create_dir_all(&temp_dir);
        let temp = temp_dir.join(format!("gotek-{}", safe_host_name(out_name)));
        self.gotek_outcome = None;
        self.gotek_job = Some(GotekJob::start(
            self.gotek_source.clone(),
            temp,
            dest,
            format,
            self.gotek_disk_format.clone(),
        ));
        self.screen = Screen::GotekSending;
    }

    fn start_browse(&mut self) {
        let Some(it) = self.selected_file() else {
            return;
        };
        let name = item_file_name(&it);
        let ext = Path::new(&name)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("");
        // IPF is a flux master `gw` can't read (hxcfe + capsimage only) — offer the
        // import chooser rather than the gw flux-browse path.
        if ext.eq_ignore_ascii_case("ipf") {
            self.start_ipf(&it);
            return;
        }
        // A flux/bit-stream master — or a sector container like Teledisk `.td0` /
        // ImageDisk `.imd` — can't be read by the filesystem tools; decode it to a
        // raw sector image first (edits are re-encoded back on save).
        if matches!(it.kind, MediaKind::Flux) || formats::needs_decode(ext) {
            self.begin_flux_browse(&it);
            return;
        }

        let (id, path, fs_driver, fs_format) =
            (it.id, it.path.clone(), it.fs_driver.clone(), it.fs_format.clone());
        self.browse_id = id;
        self.browse_image = PathBuf::from(&path);
        // Ordinary image: not a decoded master.
        self.browse_master = None;
        self.browse_master_format.clear();

        // Known driver → open directly (asking a CP/M format only if needed).
        if let Some(driver) = fs_driver.as_deref().and_then(FsKind::from_id) {
            self.browse_driver = driver;
            if driver.needs_format() {
                match fs_format {
                    Some(fmt) => {
                        self.browse_format = fmt;
                        self.open_browser();
                    }
                    None => self.open_browse_format_picker(),
                }
            } else {
                // Self-describing filesystem: no format applies — drop any stale
                // one so it isn't shown in the header.
                self.browse_format.clear();
                self.open_browser();
            }
            return;
        }

        // Unknown → pick a driver, pre-selecting the best guess (the image's own
        // contents where it identifies itself, else its extension).
        self.open_driver_picker(PickMode::Browse, FsKind::guess(Path::new(&path)));
    }

    /// Convert the highlighted flux master (`.scp`/`.hfe`/`.raw`) into a permanent
    /// decoded sector image saved in the library (e.g. `.adf`/`.img`), catalogued
    /// as a derived image beside the master. TRS-80 goes through HxC to `.dmk`
    /// (gw can't); everything else through `gw convert`. Needs the target disk
    /// format — the catalogued one if present, otherwise the user picks it.
    fn start_convert(&mut self) {
        let Some(it) = self.selected_file() else {
            return;
        };
        let ext = Path::new(&it.path)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("");
        // IPF has its own chooser (flux master vs decoded image), via hxcfe.
        if ext.eq_ignore_ascii_case("ipf") {
            self.start_ipf(&it);
            return;
        }
        if !(matches!(it.kind, MediaKind::Flux) || formats::needs_decode(ext)) {
            self.notice = Some(
                "Convert only applies to flux captures (.scp / .hfe / .raw) and sector \
                 containers (.td0 / .imd)."
                    .to_string(),
            );
            return;
        }
        self.browse_id = it.id;
        self.browse_master = Some(PathBuf::from(&it.path));
        self.flow = Flow::Convert;

        // TRS-80 can't be decoded by gw (no format, and gw can't write DMK) — it
        // goes through HxC. The result is a real `.dmk` in the library.
        if matches!(it.fs_driver.as_deref().and_then(FsKind::from_id), Some(FsKind::Trs)) {
            self.decode_trs_flux_to_library();
            return;
        }
        if !self.gw_ready() {
            self.notice = Some("gw is required to convert this flux capture.".to_string());
            return;
        }
        // Use the catalogued gw format, else ask (same picker as flux-browse).
        match self.master_item().and_then(|m| m.format).filter(|f| !f.trim().is_empty()) {
            Some(fmt) => self.decode_to_library(&fmt),
            None => {
                if self.formats.is_empty() {
                    self.formats = formats::list_formats();
                }
                if self.formats.is_empty() {
                    self.notice = Some("Could not read the format list from gw.".to_string());
                    return;
                }
                self.format_filter.clear();
                self.format_state.select(Some(0));
                self.notice =
                    Some("Pick the disk format to convert this flux capture to.".to_string());
                self.screen = Screen::FormatPicker;
            }
        }
    }

    /// Decode the current flux master with `gw_format` into a permanent sector
    /// image saved in the library. Runs on a worker thread with a progress bar
    /// (`Screen::Converting`); the result is catalogued in `finalize_convert`.
    fn decode_to_library(&mut self, gw_format: &str) {
        let Some(master) = self.browse_master.clone() else {
            return;
        };
        let master_item = self.master_item();
        // Remember the format on the master so future browses skip the picker.
        let _ = self.core.catalog.update_format(self.browse_id, gw_format);

        let ext = formats::decoded_container_ext(gw_format);
        let out = unique_sibling(&master, ext);

        // Stash what finalize_convert needs once the decode lands.
        self.convert_out = out.clone();
        self.convert_format = gw_format.to_string();
        self.convert_from = file_name(&master);
        self.convert_fs_driver = master_item
            .as_ref()
            .and_then(|m| m.fs_driver.clone())
            // A Mac decode lands in a plain `.img`, which the extension guess
            // would call FAT.
            .or_else(|| gw_format.starts_with("mac.").then(|| FsKind::Mac.id().to_string()))
            .or_else(|| FsKind::guess_from_ext(ext).map(|k| k.id().to_string()));

        self.convert_job = Some(ConvertJob::start(master, out, gw_format.to_string()));
        self.browse_master = None;
        self.screen = Screen::Converting;
    }

    /// A running convert finished: catalogue the new image (on success) and return
    /// to the library.
    fn finalize_convert(&mut self) {
        let result = self.convert_job.take().and_then(|j| j.result);
        self.screen = Screen::Library;
        match result {
            Some(Ok(())) => {
                let out = self.convert_out.clone();
                let size = std::fs::metadata(&out).map(|m| m.len() as i64).unwrap_or(0);
                let sha = gwm_core::util::sha256_file(&out).ok();
                let item = NewMediaItem {
                    kind: MediaKind::Image,
                    path: out.to_string_lossy().into_owned(),
                    format: Some(self.convert_format.clone()),
                    system: Some(formats::system_for_format(&self.convert_format).to_string()),
                    size_bytes: size,
                    sha256: sha,
                    source: Source::Import,
                    remote_id: None,
                    tags: Vec::new(),
                    notes: Some(format!("Decoded from flux {}", self.convert_from)),
                    fs_format: None,
                    fs_driver: self.convert_fs_driver.clone(),
                };
                match self.core.catalog.insert(&item) {
                    Ok(_) => {
                        let _ = self.reload_library();
                        self.notice = Some(format!("Converted to {}", file_name(&out)));
                    }
                    Err(err) => {
                        self.notice = Some(format!("Converted, but cataloguing failed: {err}"))
                    }
                }
            }
            Some(Err(err)) => {
                self.notice = Some(format!("Could not convert {}: {err}", self.convert_from))
            }
            None => {}
        }
    }

    /// Start importing an IPF: check the tools, then show the flux-master-vs-ADF
    /// chooser. IPF decodes only through hxcfe + the SPS capsimage library; if
    /// either is missing, send the user to Tools (preselected) rather than failing.
    fn start_ipf(&mut self, it: &MediaItem) {
        if !convert::hxcfe_available() {
            self.notice = Some(
                "IPF files need HxC (hxcfe) — press Enter in Tools to install it.".to_string(),
            );
            self.enter_tools();
            self.preselect_tool("hxcfe");
            return;
        }
        if !gwm_core::tools::capsimg_installed() {
            self.notice = Some(
                "IPF files need the SPS CAPSImage library — press Enter in Tools to install it."
                    .to_string(),
            );
            self.enter_tools();
            self.preselect_tool("capsimg");
            return;
        }
        self.browse_id = it.id;
        self.browse_master = Some(PathBuf::from(&it.path));
        self.convert_from = item_file_name(it);
        self.ipf_index = 0;
        self.screen = Screen::IpfChoice;
    }

    /// Point the Tools menu at a specific tool (used when an action needs one that
    /// isn't installed yet).
    fn preselect_tool(&mut self, cmd: &str) {
        if let Some(i) = gwm_core::tools::TOOLS.iter().position(|t| t.cmd == cmd) {
            self.tools_index = i;
        }
    }

    fn on_ipf_choice_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Esc | KeyCode::Backspace | KeyCode::Char('q') => {
                self.browse_master = None;
                self.screen = Screen::Library;
            }
            KeyCode::Up | KeyCode::Char('k') => self.ipf_index = 0,
            KeyCode::Down | KeyCode::Char('j') => self.ipf_index = 1,
            KeyCode::Enter => self.decode_ipf(self.ipf_index),
            _ => {}
        }
    }

    /// Decode the chosen IPF into the library: `mode` 0 → an `.hfe` flux master
    /// (preserves protection, browsable + writable), 1 → a browsable `.adf` sector
    /// image. hxcfe is fast enough to run inline (like the TRS-80 path).
    fn decode_ipf(&mut self, mode: usize) {
        let Some(master) = self.browse_master.clone() else {
            return;
        };
        let flux = mode == 0;
        let ext = if flux { "hfe" } else { "adf" };
        let out = unique_sibling(&master, ext);
        let res = if flux {
            convert::ipf_to_hfe(&master, &out)
        } else {
            convert::ipf_to_adf(&master, &out)
        };
        self.browse_master = None;
        self.screen = Screen::Library;
        if let Err(err) = res {
            self.notice = Some(format!("Could not convert {}: {err}", self.convert_from));
            return;
        }
        let size = std::fs::metadata(&out).map(|m| m.len() as i64).unwrap_or(0);
        let sha = gwm_core::util::sha256_file(&out).ok();
        let item = NewMediaItem {
            // A flux master (.hfe) is catalogued as Flux so it browses/writes via the
            // flux path; a decoded .adf is an ordinary Amiga image.
            kind: if flux { MediaKind::Flux } else { MediaKind::Image },
            path: out.to_string_lossy().into_owned(),
            format: if flux { None } else { Some("amiga.amigados".to_string()) },
            system: Some("Amiga".to_string()),
            size_bytes: size,
            sha256: sha,
            source: Source::Import,
            remote_id: None,
            tags: Vec::new(),
            notes: Some(format!("Converted from IPF {}", self.convert_from)),
            fs_format: None,
            fs_driver: Some(FsKind::Amiga.id().to_string()),
        };
        match self.core.catalog.insert(&item) {
            Ok(_) => {
                let _ = self.reload_library();
                self.notice = Some(format!("Converted IPF to {}", file_name(&out)));
            }
            Err(err) => self.notice = Some(format!("Converted, but cataloguing failed: {err}")),
        }
    }

    /// Browse a flux/bit-stream master (`.hfe`/`.scp`): decode it to a working
    /// sector image and open the browser on that. The master stays the source of
    /// truth — edits are folded back in `after_image_modified`.
    fn begin_flux_browse(&mut self, it: &MediaItem) {
        self.browse_id = it.id;
        self.browse_master = Some(PathBuf::from(&it.path));
        self.browse_master_format.clear();
        // Carry over the browse filesystem format the master already remembers
        // (used for CP/M).
        self.browse_format = it.fs_format.clone().unwrap_or_default();

        // Route by the target filesystem. TRS-80 can't be decoded by gw at all
        // (no format, and gw can't write DMK) — it goes through HxC. Everything
        // else decodes with gw. If the driver isn't remembered yet, ask for it —
        // that's the CP/M · FAT · Commodore · TRS-80 · Amiga · Apple menu.
        match it.fs_driver.as_deref().and_then(FsKind::from_id) {
            Some(FsKind::Trs) => self.decode_trs_flux_to_library(),
            Some(driver) => {
                self.browse_driver = driver;
                self.begin_gw_decode();
            }
            None => self.open_driver_picker(PickMode::Browse, None),
        }
    }

    /// Continue a flux browse down the `gw convert` path once the target driver is
    /// known (everything except TRS-80). Needs a gw disk format — the catalogued
    /// one if present, otherwise the user picks it.
    fn begin_gw_decode(&mut self) {
        if !self.gw_ready() {
            self.notice = Some("gw is required to decode this flux capture.".to_string());
            return;
        }
        if self.formats.is_empty() {
            self.formats = formats::list_formats();
        }
        if self.formats.is_empty() {
            self.notice = Some("Could not read the format list from gw.".to_string());
            return;
        }
        // Always ask which format to decode a flux master with: the right choice
        // (single- vs double-sided, hard-sectored, …) can't be derived from the
        // file, and a wrong pick used to be saved with no way to change it. The
        // last-used format is pre-selected, so confirming it is a single keystroke
        // while a different disk type is still one filter away.
        let remembered = self
            .master_item()
            .and_then(|m| m.format)
            .filter(|f| !f.trim().is_empty())
            // Browsing a Mac capture with nothing remembered: start on the 800 KB
            // GCR format rather than the top of the list (400 KB and the 1.44 MB
            // MFM `ibm.1440` are a couple of keystrokes away).
            .or_else(|| (self.browse_driver == FsKind::Mac).then(|| "mac.800".to_string()));
        self.flow = Flow::Decode;
        self.format_filter.clear();
        let idx = {
            let ff = self.filtered_formats();
            remembered
                .as_deref()
                .and_then(|w| ff.iter().position(|f| *f == w))
                .unwrap_or(0)
        };
        self.format_state.select(Some(idx));
        self.notice = Some("Pick the disk format to decode this flux capture.".to_string());
        self.screen = Screen::FormatPicker;
    }

    /// The catalog row for the flux master currently being browsed.
    fn master_item(&self) -> Option<MediaItem> {
        self.library.iter().find(|x| x.id == self.browse_id).cloned()
    }

    /// Where a flux master's decoded working image lives (outside the library so
    /// the importer never picks it up). Re-created from the master on each browse.
    fn flux_work_path(&self, ext: &str) -> PathBuf {
        std::env::temp_dir().join(format!("lubeshop-flux-{}.{ext}", self.browse_id))
    }

    /// Decode the current flux master with `gw_format` and open the browser on the
    /// resulting sector image. The target driver is already set in
    /// `self.browse_driver`.
    fn decode_and_open(&mut self, gw_format: &str) {
        let Some(master) = self.browse_master.clone() else {
            return;
        };
        self.browse_master_format = gw_format.to_string();
        // Remember the format on the master so we skip the picker next time.
        let _ = self.core.catalog.update_format(self.browse_id, gw_format);

        let ext = formats::decoded_container_ext(gw_format);
        let master_ext = master
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_string();
        // A container gw can read but not write back (Teledisk .td0) can't take
        // re-encoded edits, so decode it ONE-WAY to a permanent image saved beside
        // it in the library and browse that — the image, not the .td0, becomes the
        // thing you keep and edit (the TRS-80 model). Everything else decodes to a
        // temp work image whose edits fold back into the master on save.
        let one_way = formats::is_read_only_container(&master_ext);
        let work = if one_way {
            unique_sibling(&master, ext)
        } else {
            self.flux_work_path(ext)
        };
        if let Err(err) = convert::convert(&master, &work, gw_format) {
            self.notice = Some(format!("Could not decode {}: {err}", master.display()));
            self.screen = Screen::Library;
            return;
        }
        if one_way {
            // The decoded file is permanent, so from here on treat it as an
            // ordinary library image: edits save in place (with the usual
            // originals/ backup) and never try to re-encode into the master.
            self.browse_master = None;
            self.browse_master_format.clear();
            let size = std::fs::metadata(&work).map(|m| m.len() as i64).unwrap_or(0);
            let sha = gwm_core::util::sha256_file(&work).ok();
            let item = NewMediaItem {
                kind: MediaKind::Image,
                path: work.to_string_lossy().into_owned(),
                format: Some(gw_format.to_string()),
                system: Some(formats::system_for_format(gw_format).to_string()),
                size_bytes: size,
                sha256: sha,
                source: Source::Import,
                remote_id: None,
                tags: Vec::new(),
                notes: Some(format!("Decoded from {}", file_name(&master))),
                fs_format: None,
                fs_driver: Some(self.browse_driver.id().to_string()),
            };
            match self.core.catalog.insert(&item) {
                Ok(id) => {
                    let _ = self.reload_library();
                    self.browse_id = id;
                    self.notice = Some(format!(
                        "Decoded to {} — edits are saved there; the {} stays untouched.",
                        file_name(&work),
                        master_ext.to_uppercase()
                    ));
                }
                Err(err) => {
                    self.notice = Some(format!("Decoded, but cataloguing failed: {err}"));
                }
            }
        }
        self.browse_image = work;
        // CP/M still needs a diskdef; other drivers self-describe.
        if self.browse_driver.needs_format() && self.browse_format.is_empty() {
            self.open_browse_format_picker();
        } else {
            self.open_browser();
        }
    }

    /// Decode a TRS-80 flux capture (`.raw`/`.hfe`) to a real `.dmk` saved beside
    /// the master in the library, catalogue it as a derived image, and browse it
    /// as an ordinary DMK. One-way: flux can't be regenerated from edited sectors,
    /// so the DMK — not the flux — becomes the thing you keep and edit.
    fn decode_trs_flux_to_library(&mut self) {
        if !convert::hxcfe_available() {
            self.notice = Some(
                "HxC (hxcfe) is required to decode TRS-80 flux — install it from Tools."
                    .to_string(),
            );
            return;
        }
        let Some(master) = self.browse_master.clone() else {
            return;
        };
        let dmk = unique_sibling(&master, "dmk");
        if let Err(err) = convert::flux_to_dmk(&master, &dmk) {
            self.notice = Some(format!("Could not decode {}: {err}", master.display()));
            self.screen = Screen::Library;
            return;
        }
        let size = std::fs::metadata(&dmk).map(|m| m.len() as i64).unwrap_or(0);
        let sha = gwm_core::util::sha256_file(&dmk).ok();
        let from = master
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_string();
        let item = NewMediaItem {
            kind: MediaKind::Image,
            path: dmk.to_string_lossy().into_owned(),
            format: None,
            system: Some("TRS-80".to_string()),
            size_bytes: size,
            sha256: sha,
            source: Source::Import,
            remote_id: None,
            tags: Vec::new(),
            notes: Some(format!("Decoded from flux {from}")),
            fs_format: None,
            fs_driver: Some(FsKind::Trs.id().to_string()),
        };
        match self.core.catalog.insert(&item) {
            Ok(id) => {
                let _ = self.reload_library();
                // The "convert" action just wants the file in the library.
                if self.flow == Flow::Convert {
                    self.browse_master = None;
                    self.screen = Screen::Library;
                    self.notice = Some(format!("Converted to {}", file_name(&dmk)));
                    return;
                }
                // Browse path: open the new DMK as an ordinary library image.
                self.browse_id = id;
                self.browse_image = dmk;
                self.browse_master = None;
                self.browse_master_format.clear();
                self.browse_driver = FsKind::Trs;
                self.browse_format.clear();
                self.notice = Some(format!("Decoded flux to {}", item.path));
                self.open_browser();
            }
            Err(err) => self.notice = Some(format!("Decoded, but cataloguing failed: {err}")),
        }
    }

    /// Re-pick the filesystem driver/format for the selected library image
    /// without having to open the (possibly garbled) browser first. Opens the
    /// driver picker pre-set to the remembered driver, or the best guess.
    fn reformat_selected(&mut self) {
        let Some(it) = self.selected_file() else { return };
        self.browse_id = it.id;
        self.browse_image = PathBuf::from(&it.path);
        let current = it.fs_driver.as_deref().and_then(FsKind::from_id);
        let preselect = current.or_else(|| FsKind::guess(Path::new(&it.path)));
        self.open_driver_picker(PickMode::Browse, preselect);
    }

    /// A driver instance for the currently-browsed image.
    fn browse_fs(&self) -> Box<dyn ImageFs> {
        let format = self
            .browse_driver
            .needs_format()
            .then_some(self.browse_format.as_str());
        self.browse_driver.open(format)
    }

    fn open_driver_picker(&mut self, mode: PickMode, preselect: Option<FsKind>) {
        // Show every applicable driver — including ones whose tool isn't installed
        // yet — so a user with, say, a FAT image always sees "FAT" and can be sent
        // to install mtools, instead of the option silently vanishing. Availability
        // is cached here (it probes PATH) so rendering stays cheap.
        self.driver_items = FsKind::ALL
            .iter()
            .copied()
            // Read-only drivers (TRS-80) can't create blank images.
            .filter(|k| !matches!(mode, PickMode::Create) || k.can_create())
            .collect();
        self.driver_available = self.driver_items.iter().map(|k| k.available()).collect();
        self.pick_mode = mode;
        self.driver_index = preselect
            .and_then(|p| self.driver_items.iter().position(|k| *k == p))
            .unwrap_or(0);
        self.screen = Screen::DriverPicker;
    }

    fn on_driver_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Esc | KeyCode::Char('q') => {
                self.screen = match self.pick_mode {
                    PickMode::Browse => Screen::Library,
                    PickMode::Create => Screen::Menu,
                };
            }
            KeyCode::Up | KeyCode::Char('k') => {
                let n = self.driver_items.len();
                if n > 0 {
                    self.driver_index = self.driver_index.checked_sub(1).unwrap_or(n - 1);
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let n = self.driver_items.len();
                if n > 0 {
                    self.driver_index = (self.driver_index + 1) % n;
                }
            }
            KeyCode::Enter => {
                let Some(driver) = self.driver_items.get(self.driver_index).copied() else {
                    return;
                };
                // Tool not installed: send the user to the Tools menu (with that
                // tool preselected) rather than proceeding to a guaranteed failure.
                if !self.driver_available.get(self.driver_index).copied().unwrap_or(true) {
                    self.notice = Some(format!(
                        "{} needs its tool installed — press Enter in Tools to get it.",
                        driver.short_label()
                    ));
                    self.enter_tools();
                    if let Some(i) = tool_index_for_driver(driver) {
                        self.tools_index = i;
                    }
                    return;
                }
                match self.pick_mode {
                    PickMode::Browse => {
                        self.browse_driver = driver;
                        let _ = self.core.catalog.update_fs_driver(self.browse_id, driver.id());
                        let _ = self.reload_library();
                        if self.browse_master.is_some() {
                            // Decoding a flux master: route to the right engine.
                            if driver == FsKind::Trs {
                                self.decode_trs_flux_to_library();
                            } else {
                                self.begin_gw_decode();
                            }
                        } else if driver.needs_format() {
                            self.open_browse_format_picker();
                        } else {
                            // Self-describing filesystem: clear any stale format.
                            self.browse_format.clear();
                            self.open_browser();
                        }
                    }
                    PickMode::Create => {
                        self.create_driver = driver;
                        self.open_option_picker(driver.create_options());
                    }
                }
            }
            _ => {}
        }
    }

    fn open_browse_format_picker(&mut self) {
        let options = self
            .browse_driver
            .browse_formats()
            .into_iter()
            .map(|f| CreateOption { label: gwm_core::imagefs::describe_diskdef(&f), id: f })
            .collect();
        self.pick_mode = PickMode::Browse;
        self.open_option_picker(options);
    }

    fn open_option_picker(&mut self, options: Vec<CreateOption>) {
        self.option_items = options;
        self.format_filter.clear();
        self.format_state
            .select((!self.option_items.is_empty()).then_some(0));
        self.screen = Screen::OptionPicker;
    }

    /// The driver whose formats the option picker is currently showing.
    fn option_driver(&self) -> FsKind {
        match self.pick_mode {
            PickMode::Browse => self.browse_driver,
            PickMode::Create => self.create_driver,
        }
    }

    /// Settings key for an fs-format override (`driver:id`).
    fn fs_format_key(&self, id: &str) -> String {
        format!("{}:{}", self.option_driver().id(), id)
    }

    /// The effective label for an fs-format option: user override, else the
    /// option's built-in/generated label.
    pub fn fs_option_label(&self, opt: &CreateOption) -> String {
        self.core
            .settings
            .fs_format_labels
            .get(&self.fs_format_key(&opt.id))
            .cloned()
            .unwrap_or_else(|| opt.label.clone())
    }

    pub fn fs_option_is_custom(&self, id: &str) -> bool {
        self.core.settings.fs_format_labels.contains_key(&self.fs_format_key(id))
    }

    pub fn filtered_options(&self) -> Vec<&CreateOption> {
        let needle = self.format_filter.to_lowercase();
        let recent = &self.core.settings.recent_fs_formats;
        let mut matches: Vec<&CreateOption> = self
            .option_items
            .iter()
            .filter(|o| {
                needle.is_empty()
                    || o.id.to_lowercase().contains(&needle)
                    || self.fs_option_label(o).to_lowercase().contains(&needle)
            })
            .collect();
        // Float recently-used formats to the top (stable otherwise).
        matches.sort_by_key(|o| {
            recent
                .iter()
                .position(|r| r == &o.id)
                .map(|i| i as i64)
                .unwrap_or(i64::MAX)
        });
        matches
    }

    pub fn is_recent_fs_format(&self, id: &str) -> bool {
        self.core.settings.recent_fs_formats.iter().any(|f| f == id)
    }

    fn record_recent_fs_format(&mut self, id: &str) {
        let recents = &mut self.core.settings.recent_fs_formats;
        recents.retain(|f| f != id);
        recents.insert(0, id.to_string());
        recents.truncate(6);
        let _ = self.core.save_settings();
    }

    fn reset_option_selection(&mut self) {
        let any = !self.filtered_options().is_empty();
        self.format_state.select(any.then_some(0));
    }

    /// Open the label editor for the selected fs-format option, pre-filled with
    /// its effective label.
    fn begin_option_label_edit(&mut self) {
        let Some(opt) = self
            .format_state
            .selected()
            .and_then(|i| self.filtered_options().get(i).map(|o| (*o).clone()))
        else {
            return;
        };
        let key = self.fs_format_key(&opt.id);
        let mut input = TextInput::new();
        input.set(self.fs_option_label(&opt));
        self.option_editing = Some((key, opt.label, input));
    }

    fn on_option_label_edit_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        match code {
            KeyCode::Esc => self.option_editing = None,
            KeyCode::Enter => {
                if let Some((key, builtin, input)) = self.option_editing.take() {
                    let text = input.text().trim().to_string();
                    let labels = &mut self.core.settings.fs_format_labels;
                    if text.is_empty() || text == builtin {
                        labels.remove(&key);
                        self.notice = Some(format!("Reset {key} to its default label."));
                    } else {
                        labels.insert(key.clone(), text);
                        self.notice = Some(format!("Saved label for {key}."));
                    }
                    let _ = self.core.save_settings();
                }
            }
            _ => {
                if let Some((_, _, input)) = self.option_editing.as_mut() {
                    edit_input(input, code, mods);
                }
            }
        }
    }

    fn on_option_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        if self.option_editing.is_some() {
            self.on_option_label_edit_key(code, mods);
            return;
        }
        match code {
            KeyCode::Esc => self.screen = Screen::DriverPicker,
            // Ctrl+E: edit the selected format's label.
            KeyCode::Char('e') if mods.contains(KeyModifiers::CONTROL) => {
                self.begin_option_label_edit();
            }
            KeyCode::Up => {
                let n = self.filtered_options().len();
                move_list(&mut self.format_state, n, -1);
            }
            KeyCode::Down => {
                let n = self.filtered_options().len();
                move_list(&mut self.format_state, n, 1);
            }
            KeyCode::Backspace => {
                self.format_filter.pop();
                self.reset_option_selection();
            }
            KeyCode::Enter => {
                let choice = self
                    .format_state
                    .selected()
                    .and_then(|i| self.filtered_options().get(i).map(|o| (*o).clone()));
                if let Some(opt) = choice {
                    self.record_recent_fs_format(&opt.id);
                    match self.pick_mode {
                        PickMode::Browse => {
                            self.browse_format = opt.id.clone();
                            let _ = self.core.catalog.update_fs_format(self.browse_id, &opt.id);
                            let _ = self.reload_library();
                            self.open_browser();
                        }
                        PickMode::Create => {
                            self.create_option = opt.id.clone();
                            let ext = self.create_driver.default_extension(&opt.id);
                            let base = opt.id.replace(['/', ' '], "_");
                            self.create_input.set(format!("{base}.{ext}"));
                            self.screen = Screen::NewImageName;
                        }
                    }
                }
            }
            KeyCode::Char(c) if is_typing(mods) => {
                self.format_filter.push(c);
                self.reset_option_selection();
            }
            _ => {}
        }
    }

    fn enter_create_flow(&mut self) {
        self.open_driver_picker(PickMode::Create, None);
    }

    fn on_new_image_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        match code {
            KeyCode::Esc => self.screen = Screen::OptionPicker,
            KeyCode::Enter => self.do_create(),
            _ => edit_input(&mut self.create_input, code, mods),
        }
    }

    fn do_create(&mut self) {
        let name = self.create_input.text().trim().replace('/', "_");
        let name = if name.is_empty() {
            format!("new.{}", self.create_driver.default_extension(&self.create_option))
        } else {
            name
        };
        let path = self.lib_base().join(&name);
        if path.exists() {
            self.notice = Some("A file with that name already exists.".to_string());
            return;
        }

        match self.create_driver.create(&self.create_option, &path) {
            Ok(()) => {
                let size = std::fs::metadata(&path).map(|m| m.len() as i64).unwrap_or(0);
                let needs_format = self.create_driver.needs_format();
                // Record the physical gw disk format for CP/M diskdefs that map to
                // one (hard-sectored NorthStar/Micropolis), so Send-to-Gotek can
                // encode the disk through gw rather than failing hxcfe.
                let gw_format = needs_format
                    .then(|| formats::gw_format_for_cpm_diskdef(&self.create_option))
                    .flatten()
                    .map(str::to_string);
                let item = NewMediaItem {
                    kind: MediaKind::Image,
                    path: path.to_string_lossy().into_owned(),
                    format: gw_format,
                    system: Some(self.create_driver.label().to_string()),
                    size_bytes: size,
                    sha256: gwm_core::util::sha256_file(&path).ok(),
                    source: Source::Import,
                    remote_id: None,
                    tags: Vec::new(),
                    notes: Some(format!("created · {}", self.create_option)),
                    // Remember the driver (and format, if it needs one) for browsing.
                    fs_format: needs_format.then(|| self.create_option.clone()),
                    fs_driver: Some(self.create_driver.id().to_string()),
                };
                let _ = self.core.catalog.insert(&item);
                let _ = self.reload_library();
                self.notice = Some(format!("Created {name}"));
                self.screen = Screen::Library;
            }
            Err(err) => self.notice = Some(format!("Create failed: {err}")),
        }
    }

    fn open_browser(&mut self) {
        let fs = self.browse_fs();
        match fs.list(&self.browse_image) {
            Ok(entries) => {
                self.browse_entries = entries;
                self.browse_state
                    .select((!self.browse_entries.is_empty()).then_some(0));
                self.browse_usage = fs.usage(&self.browse_image).ok();
                self.write_browse_listing();
                self.load_originals();
                self.browse_focus = Focus::Files;
                if self.clip_state.selected().is_none() && !self.clipboard.is_empty() {
                    self.clip_state.select(Some(0));
                }
                self.screen = Screen::Browse;
            }
            Err(err) => {
                // Wrong driver/format? Let the user re-pick instead of bailing.
                self.open_driver_picker(PickMode::Browse, Some(self.browse_driver));
                self.notice = Some(format!(
                    "Could not read as {}: {err} — or try a different filesystem",
                    self.browse_driver.label()
                ));
            }
        }
    }

    /// Write a `<image>.txt` sidecar listing the disk's contents next to the
    /// real library file (the flux master for a decoded master, else the image
    /// itself — never the temporary decode). Best-effort and silent; refreshed
    /// on every browse, so it also picks up inserts/deletes.
    fn write_browse_listing(&self) {
        let target = self.browse_master.as_ref().unwrap_or(&self.browse_image);
        let desc = if self.browse_format.is_empty() {
            self.browse_driver.label().to_string()
        } else {
            format!("{} — {}", self.browse_driver.label(), self.browse_format)
        };
        let _ = gwm_core::imagefs::write_file_listing(target, &desc, &self.browse_entries);
    }

    fn selected_entry(&self) -> Option<FileEntry> {
        self.browse_state
            .selected()
            .and_then(|i| self.browse_entries.get(i).cloned())
    }

    fn on_browse_key(&mut self, code: KeyCode) {
        // Keys common to both panes.
        match code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Backspace => {
                self.screen = Screen::Library;
                // Leaving a decoded flux master: forget it so the next browse of
                // an ordinary image isn't mistaken for one.
                self.browse_master = None;
                self.browse_master_format.clear();
                return;
            }
            KeyCode::Tab | KeyCode::BackTab => {
                self.browse_focus = match self.browse_focus {
                    Focus::Files => Focus::Clip,
                    Focus::Clip => Focus::Files,
                };
                return;
            }
            _ => {}
        }

        match self.browse_focus {
            Focus::Files => match code {
                KeyCode::Up | KeyCode::Char('k') => {
                    move_list(&mut self.browse_state, self.browse_entries.len(), -1)
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    move_list(&mut self.browse_state, self.browse_entries.len(), 1)
                }
                KeyCode::Char('r') => self.open_browser(),
                KeyCode::Char('f') => {
                    // Re-pick the filesystem/format for this image.
                    self.open_driver_picker(PickMode::Browse, Some(self.browse_driver));
                }
                KeyCode::Char('c') => self.copy_to_clipboard(),
                KeyCode::Char('x') => {
                    if self.selected_entry().is_some() {
                        self.path_input
                            .set(self.core.paths.library_dir.to_string_lossy().into_owned());
                        self.screen = Screen::BrowseInput;
                    }
                }
                KeyCode::Char('i') => {
                    self.file_browse_mode = FileBrowseMode::InsertFile;
                    self.file_browser = Some(FileBrowser::new(self.host_dir.clone()));
                    self.screen = Screen::FileBrowse;
                }
                KeyCode::Char('d') => {
                    if self.selected_entry().is_some() {
                        self.screen = Screen::BrowseConfirmDelete;
                    }
                }
                KeyCode::Char('R') => self.restore_original(),
                KeyCode::Char('h') => {
                    if let Some(entry) = self.selected_entry() {
                        let dir = self.clip_dir();
                        let _ = std::fs::create_dir_all(&dir);
                        let temp = dir.join(format!("hex-{}", safe_host_name(&entry.name)));
                        match self.browse_fs().extract(&self.browse_image, &entry, &temp) {
                            Ok(()) => {
                                self.open_hex(&temp, entry.name.clone(), Screen::Browse, Some(entry.clone()))
                            }
                            Err(err) => self.notice = Some(format!("Could not read file: {err}")),
                        }
                    }
                }
                KeyCode::Char('t') => {
                    if let Some(entry) = self.selected_entry() {
                        let dir = self.clip_dir();
                        let _ = std::fs::create_dir_all(&dir);
                        let temp = dir.join(format!("txt-{}", safe_host_name(&entry.name)));
                        match self.browse_fs().extract(&self.browse_image, &entry, &temp) {
                            Ok(()) => self.open_text(&temp, entry.name.clone(), entry.clone()),
                            Err(err) => self.notice = Some(format!("Could not read file: {err}")),
                        }
                    }
                }
                _ => {}
            },
            Focus::Clip => match code {
                KeyCode::Up | KeyCode::Char('k') => {
                    move_list(&mut self.clip_state, self.clipboard.len(), -1)
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    move_list(&mut self.clip_state, self.clipboard.len(), 1)
                }
                KeyCode::Enter | KeyCode::Char('p') => self.paste_from_clipboard(),
                KeyCode::Char('d') => self.remove_from_clipboard(),
                _ => {}
            },
        }
    }

    fn clip_dir(&self) -> PathBuf {
        std::env::temp_dir().join(format!("gwm-clip-{}", std::process::id()))
    }

    fn copy_to_clipboard(&mut self) {
        let Some(entry) = self.selected_entry() else {
            return;
        };
        let dir = self.clip_dir();
        if std::fs::create_dir_all(&dir).is_err() {
            self.notice = Some("Could not create clipboard staging folder.".to_string());
            return;
        }
        let staged = dir.join(format!("{}-{}", self.clip_seq, safe_host_name(&entry.name)));
        self.clip_seq += 1;
        match self.browse_fs().extract(&self.browse_image, &entry, &staged) {
            Ok(()) => {
                self.clipboard.push(ClipItem {
                    name: entry.name.clone(),
                    path: staged,
                });
                if self.clip_state.selected().is_none() {
                    self.clip_state.select(Some(0));
                }
                self.notice = Some(format!("Copied {} to the clipboard", entry.name));
            }
            Err(err) => self.notice = Some(format!("Copy failed: {err}")),
        }
    }

    fn paste_from_clipboard(&mut self) {
        let item = self
            .clip_state
            .selected()
            .and_then(|i| self.clipboard.get(i).cloned());
        if let Some(item) = item {
            match self
                .browse_fs()
                .insert(&self.browse_image, &item.path, &item.name, 0)
            {
                Ok(()) => {
                    self.notice = Some(format!("Inserted {} from the clipboard", item.name));
                    self.after_image_modified();
                }
                Err(err) => self.notice = Some(format!("Insert failed: {err}")),
            }
            self.open_browser();
            self.browse_focus = Focus::Clip;
        }
    }

    fn remove_from_clipboard(&mut self) {
        if let Some(i) = self.clip_state.selected() {
            if i < self.clipboard.len() {
                let item = self.clipboard.remove(i);
                let _ = std::fs::remove_file(&item.path);
                let len = self.clipboard.len();
                self.clip_state
                    .select((len > 0).then(|| i.min(len - 1)));
            }
        }
    }

    fn on_browse_input_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        match code {
            KeyCode::Esc => self.screen = Screen::Browse,
            KeyCode::Enter => self.do_extract(),
            _ => edit_input(&mut self.path_input, code, mods),
        }
    }

    fn do_extract(&mut self) {
        let Some(entry) = self.selected_entry() else {
            self.screen = Screen::Browse;
            return;
        };
        let raw = self.path_input.text().trim();
        let mut dest = if raw.is_empty() {
            self.core.paths.library_dir.clone()
        } else {
            PathBuf::from(raw)
        };
        if dest.is_dir() {
            dest = dest.join(safe_host_name(&entry.name));
        }
        match self.browse_fs().extract(&self.browse_image, &entry, &dest) {
            Ok(()) => self.notice = Some(format!("Extracted to {}", dest.display())),
            Err(err) => self.notice = Some(format!("Extract failed: {err}")),
        }
        self.screen = Screen::Browse;
    }

    /// True when the host file browser is choosing a folder (storage-dir setting).
    pub fn file_browse_is_dir_mode(&self) -> bool {
        self.file_browse_mode == FileBrowseMode::PickDir
    }

    fn on_file_browse_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        let pick_dir = self.file_browse_mode == FileBrowseMode::PickDir;
        match code {
            KeyCode::Esc => {
                if let Some(fb) = self.file_browser.take() {
                    self.host_dir = fb.dir;
                }
                self.screen = if pick_dir {
                    Screen::Settings
                } else {
                    Screen::Browse
                };
            }
            KeyCode::Up => {
                if let Some(fb) = self.file_browser.as_mut() {
                    fb.move_sel(-1);
                }
            }
            KeyCode::Down => {
                if let Some(fb) = self.file_browser.as_mut() {
                    fb.move_sel(1);
                }
            }
            KeyCode::Left => {
                if let Some(fb) = self.file_browser.as_mut() {
                    fb.go_up();
                }
            }
            // In dir-pick mode: Right descends into the highlighted folder,
            // Enter chooses the *current* folder as the storage dir.
            KeyCode::Right if pick_dir => {
                let _ = self.file_browser.as_mut().and_then(FileBrowser::enter);
            }
            KeyCode::Enter if pick_dir => {
                if let Some(fb) = self.file_browser.take() {
                    let dir = fb.dir.to_string_lossy().into_owned();
                    self.host_dir = fb.dir;
                    match self.core.apply_storage_dir(Some(dir)) {
                        Ok(()) => {
                            let _ = self.reload_library();
                            self.theme = theme::by_name(&self.core.settings.theme);
                            // Import the new store's existing files in the
                            // background (drop any scan of the old store first).
                            self.index_job = None;
                            self.start_indexing();
                            self.notice =
                                Some("Store directory updated — indexing in the background.".to_string());
                        }
                        Err(err) => {
                            self.notice = Some(format!("Could not set store dir: {err}"))
                        }
                    }
                    self.settings_index = 1;
                    self.screen = Screen::Settings;
                }
            }
            // Space ticks a file to insert (several at once, from any folder).
            // The storage-folder picker keeps Space for typing.
            KeyCode::Char(' ') if !pick_dir => {
                if let Some(fb) = self.file_browser.as_mut() {
                    if !fb.toggle_pick() {
                        self.notice = Some("Only files can be ticked — → opens a folder.".to_string());
                    }
                }
            }
            // Enter with files ticked inserts them all; otherwise it opens the
            // highlighted folder or inserts the highlighted file, as before.
            KeyCode::Enter if self.file_browser.as_ref().is_some_and(|fb| !fb.picked.is_empty()) => {
                if let Some(fb) = self.file_browser.take() {
                    self.host_dir = fb.dir;
                    self.do_insert_paths(&fb.picked);
                }
            }
            KeyCode::Right | KeyCode::Enter => {
                let picked = self.file_browser.as_mut().and_then(FileBrowser::enter);
                if let Some(file) = picked {
                    if let Some(fb) = self.file_browser.take() {
                        self.host_dir = fb.dir;
                    }
                    self.do_insert_path(&file);
                }
            }
            KeyCode::Backspace => {
                if let Some(fb) = self.file_browser.as_mut() {
                    fb.pop_filter();
                }
            }
            KeyCode::Char(c) if is_typing(mods) => {
                if let Some(fb) = self.file_browser.as_mut() {
                    fb.push_filter(c);
                }
            }
            _ => {}
        }
    }

    /// Insert several host files, then save the image back once (for a flux
    /// master that's one re-encode, not one per file). A file that won't go in
    /// (disk full, a name the filesystem refuses) is reported; the rest still go.
    fn do_insert_paths(&mut self, srcs: &[PathBuf]) {
        if srcs.len() == 1 {
            return self.do_insert_path(&srcs[0]);
        }
        let fs = self.browse_fs();
        let mut failed: Vec<(String, String)> = Vec::new();
        for src in srcs {
            let name = src.file_name().and_then(|s| s.to_str()).unwrap_or("FILE").to_string();
            if let Err(err) = fs.insert(&self.browse_image, src, &name, 0) {
                failed.push((name, err.to_string()));
            }
        }
        let done = srcs.len() - failed.len();
        if done > 0 {
            self.after_image_modified();
        }
        // Refresh the listing first, then report: what went in (or didn't) is
        // the message to keep on screen.
        self.open_browser();
        self.notice = Some(match failed.as_slice() {
            [] => format!("Inserted {done} files"),
            [(name, why)] => format!("Inserted {done} of {} — {name} failed: {why}", srcs.len()),
            [(name, why), rest @ ..] => format!(
                "Inserted {done} of {} — {name} failed: {why} (and {} more)",
                srcs.len(),
                rest.len()
            ),
        });
    }

    fn do_insert_path(&mut self, src: &Path) {
        let name = src
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("FILE")
            .to_string();
        match self.browse_fs().insert(&self.browse_image, src, &name, 0) {
            Ok(()) => {
                self.notice = Some(format!("Inserted {name}"));
                self.after_image_modified();
            }
            Err(err) => self.notice = Some(format!("Insert failed: {err}")),
        }
        self.open_browser();
    }

    fn on_browse_delete_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('q') => self.screen = Screen::Browse,
            KeyCode::Char('y') | KeyCode::Char('Y') => {
                if let Some(entry) = self.selected_entry() {
                    match self.browse_fs().delete(&self.browse_image, &entry) {
                        Ok(()) => {
                            self.notice = Some(format!("Deleted {}", entry.name));
                            self.after_image_modified();
                        }
                        Err(err) => self.notice = Some(format!("Delete failed: {err}")),
                    }
                }
                self.open_browser();
            }
            _ => {}
        }
    }

    fn after_image_modified(&mut self) {
        // Browsing a flux master? Fold the edit (made to the decoded working
        // image) back into the master, which is the real library artifact whose
        // catalog metadata we then refresh.
        let meta_path = if let Some(master) = self.browse_master.clone() {
            if let Err(err) = convert::reencode_into_master(
                &self.browse_image,
                &master,
                &self.browse_master_format,
            ) {
                self.notice = Some(format!(
                    "Saved into the image, but re-encoding to {} failed: {err}",
                    master.display()
                ));
            }
            master
        } else {
            self.browse_image.clone()
        };
        let size = std::fs::metadata(&meta_path)
            .map(|m| m.len() as i64)
            .unwrap_or(0);
        let sha = gwm_core::util::sha256_file(&meta_path).ok();
        let _ = self
            .core
            .catalog
            .update_file_meta(self.browse_id, size, sha.as_deref());
        let _ = self.reload_library();
    }

    // --- settings --------------------------------------------------------

    /// Index of the configured default drive within `DRIVE_OPTIONS`.
    fn default_drive_index(&self) -> usize {
        DRIVE_OPTIONS
            .iter()
            .position(|(id, _)| *id == self.core.settings.default_drive)
            .unwrap_or(0)
    }

    fn on_settings_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        if self.settings_editing {
            let diag = self.settings_index == SETTINGS_DIAG_ROW;
            match code {
                KeyCode::Enter => {
                    if diag {
                        self.apply_diag_command();
                    } else {
                        self.apply_storage_dir();
                    }
                    self.settings_editing = false;
                }
                KeyCode::Esc => self.settings_editing = false,
                _ if diag => edit_input(&mut self.diag_input, code, mods),
                _ => edit_input(&mut self.storage_input, code, mods),
            }
            return;
        }

        match code {
            KeyCode::Esc | KeyCode::Char('q') => self.screen = Screen::Menu,
            KeyCode::Up | KeyCode::Char('k') => {
                self.settings_index = self.settings_index.checked_sub(1).unwrap_or(SETTINGS_ROWS - 1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.settings_index = (self.settings_index + 1) % SETTINGS_ROWS;
            }
            KeyCode::Left => self.settings_adjust(-1),
            KeyCode::Right => self.settings_adjust(1),
            KeyCode::Enter => match self.settings_index {
                0 => self.cycle_theme(1),
                1 => {
                    // Browse for the store folder rather than typing a path.
                    let start = {
                        let p = &self.core.paths.store_dir;
                        if p.is_dir() { p.clone() } else { self.host_dir.clone() }
                    };
                    self.file_browse_mode = FileBrowseMode::PickDir;
                    self.file_browser = Some(FileBrowser::new(start));
                    self.screen = Screen::FileBrowse;
                }
                2 => self.cycle_default_drive(1),
                3 => self.enter_drive_tuning(),
                SETTINGS_DIAG_ROW => {
                    self.diag_input
                        .set(self.core.settings.diag_command.clone().unwrap_or_default());
                    self.settings_editing = true;
                }
                _ => {}
            },
            _ => {}
        }
    }

    /// Save the typed drive-diagnostic command (blank = detect automatically)
    /// and say straight away whether it works, so nobody has to hand-edit
    /// settings.toml — or find out on the Drive diagnostic menu later.
    fn apply_diag_command(&mut self) {
        let typed = self.diag_input.text().trim().to_string();
        self.core.settings.diag_command = (!typed.is_empty()).then_some(typed);
        let _ = self.core.save_settings();
        let cmd = diag_command(&self.core);
        match gwm_core::diag::probe_detail(&cmd) {
            Ok(()) => {
                self.diag_supported = true;
                self.notice = Some(format!("Drive diagnostic will use '{cmd}' — it works."));
            }
            Err(reason) => {
                self.diag_supported = false;
                self.notice = Some(format!("Saved, but {reason}."));
            }
        }
    }

    fn settings_adjust(&mut self, delta: isize) {
        match self.settings_index {
            0 => self.cycle_theme(delta),
            2 => self.cycle_default_drive(delta),
            _ => {}
        }
    }

    fn cycle_theme(&mut self, delta: isize) {
        let next = theme::cycle(&self.core.settings.theme, delta);
        self.theme = next;
        self.core.settings.theme = next.name.to_string();
        let _ = self.core.save_settings();
    }

    fn cycle_default_drive(&mut self, delta: isize) {
        let current = self.default_drive_index() as isize;
        let len = DRIVE_OPTIONS.len() as isize;
        let next = (current + delta).rem_euclid(len) as usize;
        self.core.settings.default_drive = DRIVE_OPTIONS[next].0.to_string();
        let _ = self.core.save_settings();
    }

    fn apply_storage_dir(&mut self) {
        let dir = self.storage_input.text().trim().to_string();
        let value = if dir.is_empty() { None } else { Some(dir) };
        match self.core.apply_storage_dir(value) {
            Ok(()) => {
                let _ = self.reload_library();
                self.theme = theme::by_name(&self.core.settings.theme);
                // Import the new store's existing files in the background.
                self.index_job = None;
                self.start_indexing();
                self.notice = Some(self.core.settings_problem.clone().unwrap_or_else(|| {
                    "Store directory updated — indexing in the background.".to_string()
                }));
            }
            Err(err) => self.notice = Some(format!("Could not set store dir: {err}")),
        }
    }

    // --- drive tuning (gw delays) ---------------------------------------

    fn enter_drive_tuning(&mut self) {
        // Seed the working values from the device, overlaid with saved overrides.
        let device = gwm_core::device::get_delays();
        self.tune_values = TUNE_PARAMS
            .iter()
            .map(|p| {
                self.core
                    .settings
                    .tuning
                    .get(p.name)
                    .copied()
                    .or_else(|| device.get(p.name).copied())
                    .unwrap_or(0)
            })
            .collect();
        self.tune_index = 0;
        self.screen = Screen::DriveTuning;
    }

    fn on_drive_tuning_key(&mut self, code: KeyCode) {
        let count = TUNE_PARAMS.len();
        match code {
            KeyCode::Esc | KeyCode::Char('q') => {
                self.settings_index = 3;
                self.screen = Screen::Settings;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.tune_index = self.tune_index.checked_sub(1).unwrap_or(count - 1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.tune_index = (self.tune_index + 1) % count;
            }
            KeyCode::Left => self.adjust_tune(-1),
            KeyCode::Right => self.adjust_tune(1),
            KeyCode::Char('r') => self.reset_tuning(),
            KeyCode::Char('s') => self.enter_tuning_save(),
            KeyCode::Char('l') => self.enter_tuning_profiles(),
            _ => {}
        }
    }

    /// Prompt for a name to save the current timings under as a profile.
    fn enter_tuning_save(&mut self) {
        self.tuning_name_input = TextInput::new();
        self.screen = Screen::TuningSaveName;
    }

    fn on_tuning_save_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        match code {
            KeyCode::Esc => self.screen = Screen::DriveTuning,
            KeyCode::Enter => {
                let name = self.tuning_name_input.text().trim().to_string();
                if name.is_empty() {
                    self.notice = Some("Enter a name for the profile.".to_string());
                    return;
                }
                // Snapshot every parameter's current value (not just overrides),
                // so recalling the profile reproduces the whole timing set.
                let profile: std::collections::HashMap<String, u32> = TUNE_PARAMS
                    .iter()
                    .enumerate()
                    .map(|(i, p)| (p.name.to_string(), self.tune_values.get(i).copied().unwrap_or(p.default)))
                    .collect();
                let existed = self.core.settings.tuning_profiles.contains_key(&name);
                self.core.settings.tuning_profiles.insert(name.clone(), profile);
                let _ = self.core.save_settings();
                self.notice = Some(format!(
                    "{} timing profile \"{name}\".",
                    if existed { "Updated" } else { "Saved" }
                ));
                self.screen = Screen::DriveTuning;
            }
            _ => edit_input(&mut self.tuning_name_input, code, mods),
        }
    }

    /// Open the recall picker: "Default (factory)" plus every saved profile.
    fn enter_tuning_profiles(&mut self) {
        self.tuning_profile_index = 0;
        self.screen = Screen::TuningProfiles;
    }

    fn on_tuning_profiles_key(&mut self, code: KeyCode) {
        let names: Vec<String> = self.core.settings.tuning_profiles.keys().cloned().collect();
        let count = names.len() + 1; // row 0 is the built-in "Default (factory)"
        match code {
            KeyCode::Esc | KeyCode::Char('q') => self.screen = Screen::DriveTuning,
            KeyCode::Up | KeyCode::Char('k') => {
                self.tuning_profile_index = self.tuning_profile_index.checked_sub(1).unwrap_or(count - 1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.tuning_profile_index = (self.tuning_profile_index + 1) % count;
            }
            KeyCode::Enter => {
                if self.tuning_profile_index == 0 {
                    self.reset_tuning(); // Default → factory gw delays
                } else if let Some(name) = names.get(self.tuning_profile_index - 1) {
                    self.load_tuning_profile(&name.clone());
                }
                self.screen = Screen::DriveTuning;
            }
            KeyCode::Char('d') | KeyCode::Char('x') => {
                // Delete the selected saved profile (row 0, Default, can't be deleted).
                if self.tuning_profile_index >= 1 {
                    if let Some(name) = names.get(self.tuning_profile_index - 1).cloned() {
                        self.core.settings.tuning_profiles.remove(&name);
                        let _ = self.core.save_settings();
                        self.notice = Some(format!("Deleted profile \"{name}\"."));
                        let new_count = names.len(); // one fewer profile, plus Default
                        self.tuning_profile_index = self.tuning_profile_index.min(new_count - 1);
                    }
                }
            }
            _ => {}
        }
    }

    /// Load a saved profile into the live `tuning`, apply it, and refresh the row values.
    fn load_tuning_profile(&mut self, name: &str) {
        let Some(profile) = self.core.settings.tuning_profiles.get(name).cloned() else {
            return;
        };
        self.core.settings.tuning = profile.clone();
        let _ = self.core.save_settings();
        let _ = gwm_core::device::apply_delays(&profile);
        self.tune_values = TUNE_PARAMS
            .iter()
            .map(|p| profile.get(p.name).copied().unwrap_or(p.default))
            .collect();
        self.notice = Some(format!("Loaded timing profile \"{name}\"."));
    }

    fn reset_tuning(&mut self) {
        self.core.settings.tuning.clear();
        let _ = self.core.save_settings();
        // Explicitly push gw's factory defaults to the device (a `gw reset`
        // does NOT restore delays).
        let defaults: std::collections::HashMap<String, u32> = TUNE_PARAMS
            .iter()
            .map(|p| (p.name.to_string(), p.default))
            .collect();
        let _ = gwm_core::device::apply_delays(&defaults);
        self.tune_values = TUNE_PARAMS.iter().map(|p| p.default).collect();
        self.notice = Some("Reset all drive timings to gw defaults.".to_string());
    }

    fn adjust_tune(&mut self, dir: isize) {
        let param = &TUNE_PARAMS[self.tune_index];
        let current = self.tune_values.get(self.tune_index).copied().unwrap_or(0);
        let next = if dir < 0 {
            current.saturating_sub(param.step)
        } else {
            (current + param.step).min(param.max)
        };
        if let Some(v) = self.tune_values.get_mut(self.tune_index) {
            *v = next;
        }
        self.core.settings.tuning.insert(param.name.to_string(), next);
        let _ = self.core.save_settings();
        let _ = gwm_core::device::apply_delays(&self.core.settings.tuning);
        self.notice = Some(format!("{} set to {} {}", param.label, next, param.unit));
    }

    // --- archive.org import ---------------------------------------------

    /// The label of the in-flight archive.org fetch, for the "working" screen.
    pub fn net_job_label(&self) -> Option<String> {
        self.net_job.as_ref().map(|j| j.label.clone())
    }

    /// Open the archive.org search screen.
    fn enter_archive(&mut self) {
        self.screen = Screen::ArchiveSearch;
    }

    fn on_archive_search_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        match code {
            KeyCode::Esc => self.screen = Screen::Menu,
            KeyCode::Enter => {
                let query = self.archive_query.text().trim().to_string();
                if query.is_empty() {
                    self.notice = Some("Type something to search for first.".to_string());
                    return;
                }
                self.net_target = Screen::ArchiveResults;
                self.net_job = Some(NetJob::start(NetRequest::Search { query, rows: 60 }));
                self.screen = Screen::ArchiveFetching;
            }
            _ => edit_input(&mut self.archive_query, code, mods),
        }
    }

    fn on_archive_fetching_key(&mut self, code: KeyCode) {
        // The worker can't be interrupted, but the user can walk away from it.
        if matches!(code, KeyCode::Esc) {
            self.net_job = None;
            self.screen = if self.net_target == Screen::ArchiveResults {
                Screen::ArchiveSearch
            } else {
                Screen::ArchiveResults
            };
        }
    }

    /// A background search/metadata fetch finished — route to its results screen.
    fn finalize_net_fetch(&mut self) {
        let Some(outcome) = self.net_job.take().and_then(|j| j.outcome) else {
            return;
        };
        match outcome {
            Ok(NetResult::Search(hits)) => {
                self.archive_hits = hits;
                self.archive_hits_state
                    .select((!self.archive_hits.is_empty()).then_some(0));
                if self.archive_hits.is_empty() {
                    self.notice = Some("No matching items on archive.org.".to_string());
                }
                // Enrich each result with its real importable-image count in the
                // background, so items with nothing to import are flagged before
                // the user drills into them.
                let ids: Vec<String> =
                    self.archive_hits.iter().map(|h| h.identifier.clone()).collect();
                self.archive_counts = vec![CountState::Pending; ids.len()];
                self.count_job = (!ids.is_empty()).then(|| CountJob::start(ids));
                self.screen = Screen::ArchiveResults;
            }
            Ok(NetResult::Files(files)) => {
                self.archive_files = files;
                self.archive_files_state
                    .select((!self.archive_files.is_empty()).then_some(0));
                if self.archive_files.is_empty() {
                    self.notice = Some(
                        "This item has no disk images or archives — only scans/metadata.".to_string(),
                    );
                }
                self.screen = Screen::ArchiveFiles;
            }
            Err(err) => {
                self.notice = Some(format!("archive.org: {err}"));
                self.screen = if self.net_target == Screen::ArchiveResults {
                    Screen::ArchiveSearch
                } else {
                    Screen::ArchiveResults
                };
            }
        }
    }

    fn on_archive_results_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Esc | KeyCode::Left => self.screen = Screen::ArchiveSearch,
            KeyCode::Up | KeyCode::Char('k') => {
                move_list(&mut self.archive_hits_state, self.archive_hits.len(), -1)
            }
            KeyCode::Down | KeyCode::Char('j') => {
                move_list(&mut self.archive_hits_state, self.archive_hits.len(), 1)
            }
            KeyCode::Enter | KeyCode::Right => {
                if let Some(hit) = self
                    .archive_hits_state
                    .selected()
                    .and_then(|i| self.archive_hits.get(i))
                {
                    let id = hit.identifier.clone();
                    self.archive_item_title = if hit.title.is_empty() {
                        hit.identifier.clone()
                    } else {
                        hit.title.clone()
                    };
                    self.net_target = Screen::ArchiveFiles;
                    self.net_job = Some(NetJob::start(NetRequest::Files { identifier: id }));
                    self.screen = Screen::ArchiveFetching;
                }
            }
            _ => {}
        }
    }

    fn on_archive_files_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Esc | KeyCode::Left => self.screen = Screen::ArchiveResults,
            KeyCode::Up | KeyCode::Char('k') => {
                move_list(&mut self.archive_files_state, self.archive_files.len(), -1)
            }
            KeyCode::Down | KeyCode::Char('j') => {
                move_list(&mut self.archive_files_state, self.archive_files.len(), 1)
            }
            KeyCode::Enter | KeyCode::Right => {
                if let Some(file) = self
                    .archive_files_state
                    .selected()
                    .and_then(|i| self.archive_files.get(i))
                    .cloned()
                {
                    let dest = self.core.paths.library_dir.join(&self.lib_subpath);
                    let clip = self.clip_dir();
                    self.download_job = Some(DownloadJob::start(file, dest, clip));
                    self.screen = Screen::ArchiveDownloading;
                }
            }
            _ => {}
        }
    }

    /// A download finished — catalogue images into the library, or stage loose
    /// files (from a game's zip) into the clipboard to paste into an image.
    fn finalize_download(&mut self) {
        let Some(result) = self.download_job.take().and_then(|j| j.result) else {
            return;
        };
        match result {
            Ok(DlOutcome::Images { paths, from_zip }) => {
                let scanned = gwm_core::library::scan_import(
                    &self.core.catalog,
                    &self.core.paths.library_dir,
                );
                let names: Vec<String> = paths
                    .iter()
                    .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(String::from))
                    .collect();
                let summary = match names.as_slice() {
                    [one] => one.clone(),
                    many => format!("{} disk images", many.len()),
                };
                self.notice = Some(match &scanned {
                    Ok(_) if from_zip => format!("Unpacked {summary} from the archive into the library."),
                    Ok(_) => format!("Imported {summary} into the library."),
                    Err(err) => format!("Imported {summary}, but the catalog scan failed: {err}"),
                });
                let _ = self.reload_library();
                self.lib_filter.clear();
                self.lib_filtering = false;
                self.screen = Screen::Library;
            }
            Ok(DlOutcome::LooseFiles { staged, source }) => {
                let n = staged.len();
                for (name, path) in staged {
                    self.clipboard.push(ClipItem { name, path });
                }
                if self.clip_state.selected().is_none() && !self.clipboard.is_empty() {
                    self.clip_state.select(Some(0));
                }
                self.notice = Some(format!(
                    "{source} had no disk image — its {n} loose file(s) are on the clipboard. \
                     Open or create an image, press b to browse, then Tab → p to paste them in."
                ));
                self.screen = Screen::ArchiveFiles;
            }
            Ok(DlOutcome::Saved { path, note }) => {
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("file")
                    .to_string();
                let _ = self.reload_library();
                self.notice = Some(format!("{name} — {note}."));
                self.screen = Screen::ArchiveFiles;
            }
            Err(err) => {
                self.notice = Some(format!("Download failed: {err}"));
                self.screen = Screen::ArchiveFiles;
            }
        }
    }

    fn on_menu_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char('q') | KeyCode::Esc => self.should_quit = true,
            // ↑/↓ move within the column; ←/→ and Tab/Shift+Tab move between
            // columns, keeping the row where the other column has one.
            KeyCode::Up | KeyCode::Char('k') => self.menu_move(0, -1),
            KeyCode::Down | KeyCode::Char('j') => self.menu_move(0, 1),
            KeyCode::Left | KeyCode::BackTab => self.menu_move(-1, 0),
            KeyCode::Right | KeyCode::Tab => self.menu_move(1, 0),
            KeyCode::Enter => self.activate_menu(self.menu_index),
            // Install an available update (only meaningful when the badge shows).
            KeyCode::Char('u') | KeyCode::Char('U') => self.start_self_update(),
            // Accelerator letters: jump straight to the item and open it.
            KeyCode::Char(c) => {
                if let Some(i) = MENU_KEYS.iter().position(|k| *k == c.to_ascii_lowercase()) {
                    self.menu_index = i;
                    self.activate_menu(i);
                }
            }
            _ => {}
        }
    }

    /// Move the menu cursor `dc` columns and `dr` rows, wrapping both ways.
    fn menu_move(&mut self, dc: isize, dr: isize) {
        let (col, row) = menu_position(self.menu_index);
        let ncols = MENU_COLUMNS.len() as isize;
        let col = (col as isize + dc).rem_euclid(ncols) as usize;
        let items = MENU_COLUMNS[col].1;
        let row = if dr == 0 {
            row.min(items.len() - 1)
        } else {
            (row.min(items.len() - 1) as isize + dr).rem_euclid(items.len() as isize) as usize
        };
        self.menu_index = items[row];
    }

    /// Open menu item `i` (Enter, or its accelerator letter).
    fn activate_menu(&mut self, i: usize) {
        match i {
            0 => self.enter_read_flow(),
            1 => self.enter_batch_read(),
            2 => self.enter_write_flow(),
            3 => self.enter_disk_test(),
            4 => self.enter_identify_flow(),
            5 => self.enter_custom_formats(),
            6 => self.reset_device(),
            7 => self.test_rpm(),
            8 => self.enter_diag(),
            9 => self.start_clean(),
            10 => self.enter_library(),
            11 => self.enter_create_flow(),
            12 => self.enter_archive(),
            13 => self.enter_tools(),
            14 => {
                self.settings_index = 0;
                self.settings_editing = false;
                self.screen = Screen::Settings;
            }
            15 => self.should_quit = true,
            16 => self.enter_disk_repair(),
            17 => self.enter_batch_write(),
            _ => {}
        }
    }

    /// Act on the "update available" badge: download + replace the binary if this
    /// install is user-owned, otherwise point the user at the release page (a
    /// package-managed binary must be updated by the package manager).
    fn start_self_update(&mut self) {
        let Some(info) = self.update_info.clone() else {
            return;
        };
        if self.update_apply.is_some() {
            return; // already updating
        }
        if !gwm_core::update::self_updatable() {
            self.notice = Some(format!(
                "Update {} is available — this install isn't user-writable; get it from {}",
                info.version,
                gwm_core::update::releases_page()
            ));
            return;
        }
        match info.asset_url {
            Some(url) => {
                self.notice = Some(format!("Downloading update {}…", info.version));
                self.update_apply = Some(UpdateApplyJob::start(url));
            }
            None => {
                self.notice = Some(format!(
                    "Update {} is available, but no download for this platform — get it from {}",
                    info.version,
                    gwm_core::update::releases_page()
                ));
            }
        }
    }

    /// Reset the attached Greaseweazle to power-on defaults (`gw reset`). Quick
    /// and non-destructive to any disk, so it runs inline with a status notice.
    fn reset_device(&mut self) {
        if !self.gw_ready() {
            return;
        }
        self.notice = Some(match gwm_core::device::reset() {
            Ok(()) => "Greaseweazle reset to power-on defaults.".to_string(),
            Err(e) => format!("gw reset failed: {e}"),
        });
    }

    /// Kick off a background `gw rpm` measurement of the default drive. The menu
    /// shows "testing…" next to the item until the reading replaces it.
    fn test_rpm(&mut self) {
        if !self.gw_ready() {
            return;
        }
        if self.rpm_job.is_some() {
            return; // already measuring
        }
        self.rpm_result = None;
        self.rpm_job = Some(RpmJob::start(self.core.settings.default_drive.clone()));
    }

    /// Text shown next to the "Test drive RPM" menu item: nothing until first
    /// used, then "testing…", then the reading or a short error.
    pub fn rpm_menu_note(&self) -> Option<String> {
        if self.rpm_job.is_some() {
            return Some("testing…".to_string());
        }
        match self.rpm_result.as_deref() {
            Some(text) => Some(text.to_string()),
            None => None,
        }
    }

    // ---- Live drive diagnostic -------------------------------------------

    /// Data rates offered on the options screen, in kbps. Rate is the one
    /// value the tool can't guess: 500kbps is both 1.2MB 5.25" HD at 360rpm
    /// and 1.44MB 3.5" HD at 300rpm, so it can't be derived from the rest.
    pub const DIAG_RATES: [u32; 4] = [250, 300, 500, 1000];
    pub const DIAG_OPT_ROWS: usize = 6;

    fn enter_diag(&mut self) {
        if !self.gw_ready() {
            return;
        }
        if !self.diag_supported {
            let reason = gwm_core::diag::probe_detail(&diag_command(&self.core))
                .err()
                .unwrap_or_else(|| "the diagnostic command is not working".to_string());
            self.notice = Some(format!(
                "The live diagnostic needs the Greaseweazle diagnostic fork: {reason}. \
                 Install it from Tools, or point at it under Settings → Drive diagnostic command."
            ));
            return;
        }
        self.diag_opts.drive = self.core.settings.default_drive.clone();
        self.diag_opt_row = 0;
        self.screen = Screen::DiagOptions;
    }

    fn on_diag_options_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Esc | KeyCode::Backspace => self.screen = Screen::Menu,
            KeyCode::Up | KeyCode::Char('k') => {
                self.diag_opt_row = self
                    .diag_opt_row
                    .checked_sub(1)
                    .unwrap_or(Self::DIAG_OPT_ROWS - 1);
            }
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
                self.diag_opt_row = (self.diag_opt_row + 1) % Self::DIAG_OPT_ROWS;
            }
            KeyCode::Enter => self.start_diag(),
            // The same options describe a surface scan, so it starts here too
            // rather than making the user fill the form in twice.
            KeyCode::Char('s') => self.start_scan(),
            _ => self.adjust_diag_opt(code),
        }
    }

    fn adjust_diag_opt(&mut self, code: KeyCode) {
        let delta: isize = match code {
            KeyCode::Left | KeyCode::Char('h') => -1,
            KeyCode::Right | KeyCode::Char('l') => 1,
            KeyCode::Char(' ') | KeyCode::Char('x') => 1,
            _ => return,
        };
        match self.diag_opt_row {
            // Drive: the same selectors gw takes, IBM/PC then Shugart.
            0 => {
                const DRIVES: [&str; 6] = ["a", "b", "0", "1", "2", "3"];
                let mut i = DRIVES
                    .iter()
                    .position(|d| *d == self.diag_opts.drive)
                    .unwrap_or(0);
                move_list_index(&mut i, DRIVES.len(), delta);
                self.diag_opts.drive = DRIVES[i].to_string();
            }
            1 => {
                let mut i = Self::DIAG_RATES
                    .iter()
                    .position(|r| *r == self.diag_opts.rate)
                    .unwrap_or(0);
                move_list_index(&mut i, Self::DIAG_RATES.len(), delta);
                self.diag_opts.rate = Self::DIAG_RATES[i];
            }
            2 => {
                self.diag_opts.encoding = if self.diag_opts.encoding == "mfm" {
                    "fm".to_string()
                } else {
                    "mfm".to_string()
                };
            }
            // Sectors/track: None = let the tool guess from rate and rpm.
            3 => match (self.diag_opts.secs, delta) {
                (None, 1) => self.diag_opts.secs = Some(1),
                (None, _) => {}
                (Some(1), -1) => self.diag_opts.secs = None,
                (Some(n), d) => {
                    self.diag_opts.secs = Some((n as isize + d).clamp(1, 64) as u32)
                }
            },
            4 => self.diag_opts.double_step = !self.diag_opts.double_step,
            // Cylinders: 35 (a 1541) up to 84, covering every drive we'd meet.
            5 => {
                self.diag_opts.cyls =
                    (self.diag_opts.cyls as isize + delta).clamp(35, 84) as u32
            }
            _ => {}
        }
    }

    fn start_diag(&mut self) {
        // Carry the user's saved drive tuning in, so the diagnostic steps the
        // same way a read does. Without this the session would use whatever
        // the firmware defaults to and mislead anyone tuning a fussy drive.
        self.diag_opts.step_delay = self.core.settings.tuning.get("step").copied();
        match DiagJob::start(&diag_command(&self.core), &self.diag_opts) {
            Ok(job) => {
                self.diag_job = Some(job);
                self.screen = Screen::Diag;
            }
            Err(err) => self.notice = Some(err),
        }
    }

    /// Keys on the live diagnostic screen. Deliberately the same letters the
    /// standalone `gw diag` uses, so muscle memory carries over.
    fn on_diag_key(&mut self, code: KeyCode) {
        use gwm_core::diag::DiagCommand;

        if matches!(code, KeyCode::Esc | KeyCode::Char('q')) {
            self.leave_diag();
            return;
        }
        let Some(job) = self.diag_job.as_mut() else {
            self.screen = Screen::Menu;
            return;
        };
        if !job.is_live() {
            // Session is over; any key returns rather than pretending the
            // controls still do something.
            self.leave_diag();
            return;
        }
        let cmd = match code {
            KeyCode::Left | KeyCode::Char('-') | KeyCode::Char(',') => DiagCommand::Step(-1),
            KeyCode::Right | KeyCode::Char('+') | KeyCode::Char('.') => DiagCommand::Step(1),
            KeyCode::Char(c) if c.is_ascii_digit() => {
                // Same as the CLI: a digit jumps to that track times ten.
                DiagCommand::Goto(c.to_digit(10).unwrap_or(0) * 10)
            }
            KeyCode::Char('h') => DiagCommand::Head(1 - job.want_head),
            KeyCode::Char('m') => DiagCommand::Motor(!job.want_motor),
            KeyCode::Char('s') => DiagCommand::Select(!job.want_select),
            KeyCode::Char('d') => DiagCommand::Density(!job.want_density),
            KeyCode::Char('r') => DiagCommand::Recal,
            _ => return,
        };
        job.send(cmd);
    }

    /// How many revolutions each track's angles are averaged over. Three takes
    /// most of the jitter out without tripling the sweep time.
    const SCAN_REVS: u32 = 3;

    /// Sweep the whole surface, measuring where every sector physically sits.
    fn start_scan(&mut self) {
        if !self.diag_supported {
            return;
        }
        self.diag_opts.step_delay = self.core.settings.tuning.get("step").copied();
        self.scan_map_path = None;
        self.scan_job = Some(ScanJob::start(
            &diag_command(&self.core),
            &self.diag_opts,
            2,
            Self::SCAN_REVS,
        ));
        self.screen = Screen::Scanning;
    }

    /// Write the scanned map next to the library and open it.
    fn finalize_scan(&mut self) {
        let Some(job) = self.scan_job.as_ref() else {
            return;
        };
        if job.tracks.is_empty() {
            self.notice = Some(match job.outcome.as_ref() {
                Some(Err(err)) => err.clone(),
                _ => "The scan measured nothing — is there a disk in the drive?".to_string(),
            });
            return;
        }
        let label = format!("drive-{}", self.diag_opts.drive.to_uppercase());
        let mut map = job.disk_map(&label);
        let bytes = gwm_core::diskmap::render(&mut map);
        let path = self.core.paths.store_dir.join(format!("{label}.surface.bmp"));
        if let Err(err) = std::fs::write(&path, &bytes) {
            self.notice = Some(format!("Could not write the surface map: {err}"));
            return;
        }
        self.scan_map_path = Some(path.clone());
        self.scan_angle_gain = map.angle_gain;
        if let Err(err) = open_in_viewer(&path) {
            self.notice = Some(format!(
                "Wrote {} but couldn't open a viewer: {err}",
                file_name(&path)
            ));
        }
    }

    fn on_scanning_key(&mut self, code: KeyCode) {
        let running = self
            .scan_job
            .as_ref()
            .map(|j| j.outcome.is_none())
            .unwrap_or(false);
        match code {
            // Stopping mid-sweep still maps whatever was measured, which is
            // the point of being able to stop a slow scan of a bad disk.
            KeyCode::Esc | KeyCode::Char('c') if running => {
                if let Some(job) = self.scan_job.as_ref() {
                    job.cancel();
                }
            }
            KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q') if !running => {
                self.scan_job = None;
                self.scan_map_path = None;
                self.screen = Screen::Menu;
            }
            _ => {}
        }
    }

    /// Leave the diagnostic, making sure the drive is released first.
    fn leave_diag(&mut self) {
        if let Some(mut job) = self.diag_job.take() {
            job.stop();
        }
        self.screen = Screen::Menu;
    }

    fn gw_ready(&mut self) -> bool {
        if !self.core.gw.available {
            self.notice = Some("gw is unavailable — check the footer.".to_string());
            return false;
        }
        true
    }

    /// "Identify disk format": scan the disk in the drive with gw's
    /// auto-detecting `ibm.scan` format and report its geometry plus the gw
    /// formats that match. Reuses the read machinery (drive picker → `ReadJob` →
    /// progress screen); there is no format to choose first.
    fn enter_identify_flow(&mut self) {
        if !self.gw_ready() {
            return;
        }
        self.flow = Flow::Identify;
        self.drive_index = 0;
        self.screen = Screen::DrivePicker;
    }

    /// Run the scan as an ordinary read into a throwaway image; `finalize_read`
    /// diverts to [`finalize_identify`](Self::finalize_identify) for this flow.
    fn start_identify(&mut self) {
        let _ = gwm_core::device::apply_delays(&self.core.settings.tuning);
        let out = std::env::temp_dir().join("lubeshop-identify.img");
        let _ = std::fs::remove_file(&out);
        // `ibm.scan` decodes every track with whatever IBM encoding it finds and
        // reports per-track geometry — exactly what identification needs.
        self.read_job = Some(ReadJob::start(
            "ibm.scan".to_string(),
            self.chosen_drive.clone(),
            false,
            false,
            None,
            out,
        ));
        self.screen = Screen::Reading;
    }

    /// The scan finished: turn what gw saw into a geometry + format suggestions.
    fn finalize_identify(&mut self) {
        let Some(job) = self.read_job.take() else {
            return;
        };
        let out = job.out_path.clone();
        if job.cancelled {
            let _ = std::fs::remove_file(&out);
            self.notice = Some("Identify cancelled.".to_string());
            self.screen = Screen::Menu;
            return;
        }
        if let Some(err) = &job.failed {
            let _ = std::fs::remove_file(&out);
            self.notice = Some(format!("Could not read the disk: {err}"));
            self.screen = Screen::Menu;
            return;
        }
        // The image size gives the sector size; the file itself is not kept.
        let bytes = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
        let _ = std::fs::remove_file(&out);
        self.identify_summary = job.summary;
        match gwm_core::identify::observe(&job.track_records(), bytes) {
            Some(obs) => {
                self.identify_cands = gwm_core::identify::candidates(&obs);
                self.identify_obs = Some(obs);
                self.identify_index = 0;
                self.screen = Screen::IdentifyDone;
            }
            None => {
                self.notice = Some(
                    "No readable IBM-style tracks found — the disk may be blank, \
                     unformatted, or a non-IBM format (GCR, hard-sectored…)."
                        .to_string(),
                );
                self.screen = Screen::Menu;
            }
        }
    }

    fn on_identify_done_key(&mut self, code: KeyCode) {
        let n = self.identify_cands.len();
        match code {
            KeyCode::Esc | KeyCode::Char('q') => {
                self.identify_obs = None;
                self.screen = Screen::Menu;
            }
            // Nothing (or nothing right) matched: make a format from the geometry.
            KeyCode::Char('c') => self.open_custom_form_from_identify(),
            KeyCode::Up | KeyCode::Char('k') if n > 0 => {
                self.identify_index = self.identify_index.checked_sub(1).unwrap_or(n - 1);
            }
            KeyCode::Down | KeyCode::Char('j') if n > 0 => {
                self.identify_index = (self.identify_index + 1) % n;
            }
            KeyCode::Enter => {
                // One keystroke from "identified" to "reading it": hand the chosen
                // format to the normal read flow (the drive is already chosen).
                if let Some(c) = self.identify_cands.get(self.identify_index) {
                    self.chosen_format = c.format.clone();
                    self.flow = Flow::Read;
                    self.identify_obs = None;
                    self.screen = Screen::DrivePicker;
                }
            }
            _ => {}
        }
    }

    // ---- custom disk formats -----------------------------------------------

    /// "Custom disk formats": list the user's own gw formats (kept in the store's
    /// diskdefs.cfg and offered in every format picker), add one, or delete one.
    fn enter_custom_formats(&mut self) {
        self.custom_formats = formats::custom_formats();
        self.custom_index = self
            .custom_index
            .min(self.custom_formats.len().saturating_sub(1));
        self.custom_pending_delete = None;
        self.screen = Screen::CustomFormats;
    }

    fn on_custom_formats_key(&mut self, code: KeyCode) {
        let n = self.custom_formats.len();
        match code {
            KeyCode::Esc | KeyCode::Char('q') => self.screen = Screen::Menu,
            KeyCode::Up | KeyCode::Char('k') if n > 0 => {
                self.custom_index = self.custom_index.checked_sub(1).unwrap_or(n - 1);
                self.custom_pending_delete = None;
            }
            KeyCode::Down | KeyCode::Char('j') if n > 0 => {
                self.custom_index = (self.custom_index + 1) % n;
                self.custom_pending_delete = None;
            }
            KeyCode::Char('n') | KeyCode::Enter => self.open_custom_form(None, false),
            // Deleting takes two presses of `d` on the same row — cheap insurance.
            KeyCode::Char('d') if n > 0 => {
                let name = self.custom_formats[self.custom_index].name.clone();
                if self.custom_pending_delete.as_deref() == Some(name.as_str()) {
                    self.delete_custom_format(&name);
                } else {
                    self.notice = Some(format!("Press d again to delete {name}."));
                    self.custom_pending_delete = Some(name);
                }
            }
            _ => {}
        }
    }

    /// Open the new-format form, optionally pre-filled from a scanned geometry.
    /// `then_read`: after saving, go straight into reading a disk with it.
    fn open_custom_form(
        &mut self,
        prefill: Option<&gwm_core::identify::Observed>,
        then_read: bool,
    ) {
        let d = gwm_core::custom_formats::CustomFormat::default();
        let (cyls, heads, mfm, secs, bps) = match prefill {
            Some(o) => (o.cyls, o.heads, o.encoding != "fm", o.spt, o.bps),
            None => (d.cyls, d.heads, d.mfm, d.secs, d.bps),
        };
        let name = match prefill {
            Some(_) => format!(
                "custom.{}-{}s-{}t-{}x{}",
                if mfm { "mfm" } else { "fm" },
                if heads == 1 { "s" } else { "d" },
                cyls,
                secs,
                bps
            ),
            None => "custom.mydisk".to_string(),
        };
        self.cf_name.set(name);
        self.cf_desc.set(String::new());
        self.cf_cyls = cyls;
        self.cf_heads = heads;
        self.cf_mfm = mfm;
        self.cf_secs = secs;
        self.cf_bps = bps;
        self.cf_interleave = d.interleave;
        self.cf_id = d.id;
        self.cf_rate = d.rate;
        self.cf_row = 0;
        self.cf_then_read = then_read;
        self.cf_return = self.screen;
        self.screen = Screen::CustomFormatForm;
    }

    /// Identify found no (or not the right) format: make one from what it saw.
    fn open_custom_form_from_identify(&mut self) {
        let obs = self.identify_obs.clone();
        self.open_custom_form(obs.as_ref(), true);
    }

    /// Rows on the custom-format form (in display order).
    const CF_ROWS: usize = 10;

    fn on_custom_form_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        match code {
            KeyCode::Esc => self.screen = self.cf_return,
            KeyCode::Up => {
                self.cf_row = self.cf_row.checked_sub(1).unwrap_or(Self::CF_ROWS - 1)
            }
            KeyCode::Down | KeyCode::Tab => self.cf_row = (self.cf_row + 1) % Self::CF_ROWS,
            KeyCode::Enter => self.save_custom_form(),
            _ => match self.cf_row {
                0 => edit_input(&mut self.cf_name, code, mods),
                1 => edit_input(&mut self.cf_desc, code, mods),
                2 => Self::adjust_num(&mut self.cf_cyls, code, 255),
                3 => Self::adjust_num(&mut self.cf_heads, code, 2),
                4 => {
                    if matches!(
                        code,
                        KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right | KeyCode::Char('x')
                    ) {
                        self.cf_mfm = !self.cf_mfm;
                    }
                }
                5 => Self::adjust_num(&mut self.cf_secs, code, 64),
                6 => Self::adjust_bps(&mut self.cf_bps, code),
                7 => Self::adjust_num(&mut self.cf_interleave, code, 64),
                8 => Self::adjust_num(&mut self.cf_id, code, 255),
                9 => Self::adjust_num(&mut self.cf_rate, code, 2000),
                _ => {}
            },
        }
    }

    /// ←/→ nudge, digits type (capped), Backspace clears — the `adjust_track` idiom.
    fn adjust_num(value: &mut u32, code: KeyCode, max: u32) {
        match code {
            KeyCode::Right => *value = (*value + 1).min(max),
            KeyCode::Left => *value = value.saturating_sub(1),
            KeyCode::Backspace | KeyCode::Delete => *value = 0,
            KeyCode::Char(c) if c.is_ascii_digit() => {
                let d = c as u32 - '0' as u32;
                *value = (*value * 10 + d).min(max);
            }
            _ => {}
        }
    }

    /// Bytes per sector steps through the sizes gw accepts; digits still type.
    fn adjust_bps(value: &mut u32, code: KeyCode) {
        use gwm_core::custom_formats::SECTOR_SIZES;
        let pos = SECTOR_SIZES.iter().position(|s| s == value);
        match code {
            KeyCode::Right => {
                let i = pos.map(|i| (i + 1).min(SECTOR_SIZES.len() - 1)).unwrap_or(2);
                *value = SECTOR_SIZES[i];
            }
            KeyCode::Left => {
                let i = pos.map(|i| i.saturating_sub(1)).unwrap_or(2);
                *value = SECTOR_SIZES[i];
            }
            _ => Self::adjust_num(value, code, 8192),
        }
    }

    fn save_custom_form(&mut self) {
        let f = gwm_core::custom_formats::CustomFormat {
            name: self.cf_name.text().trim().to_string(),
            cyls: self.cf_cyls,
            heads: self.cf_heads,
            mfm: self.cf_mfm,
            secs: self.cf_secs,
            bps: self.cf_bps,
            interleave: self.cf_interleave,
            id: self.cf_id,
            rate: self.cf_rate,
        };
        // Built-in names are off limits too: gw would silently use ours in their
        // place (`--diskdefs` replaces its list) and the user wouldn't know.
        if self.formats.is_empty() {
            self.formats = formats::list_formats();
        }
        let taken = self.formats.clone();
        if let Err(e) = f.validate(&taken) {
            self.notice = Some(e);
            return;
        }
        let path = self.core.paths.user_diskdefs();
        if let Err(e) = gwm_core::custom_formats::add(&path, &f) {
            self.notice = Some(format!("Could not save the format: {e}"));
            return;
        }
        formats::load_user_diskdefs(&path);
        self.formats.clear(); // pickers rebuild with the new name in them
        let desc = self.cf_desc.text().trim().to_string();
        let label = if desc.is_empty() { f.describe() } else { desc };
        self.core.settings.format_labels.insert(f.name.clone(), label);
        let _ = self.core.save_settings();
        self.notice = Some(format!("Saved custom format {}.", f.name));
        if self.cf_then_read {
            // Straight from "identified" to "reading it".
            self.chosen_format = f.name;
            self.flow = Flow::Read;
            self.identify_obs = None;
            self.screen = Screen::DrivePicker;
        } else {
            self.enter_custom_formats();
        }
    }

    fn delete_custom_format(&mut self, name: &str) {
        let path = self.core.paths.user_diskdefs();
        match gwm_core::custom_formats::remove(&path, name) {
            Ok(true) => {
                formats::load_user_diskdefs(&path);
                self.formats.clear();
                self.core.settings.format_labels.remove(name);
                let _ = self.core.save_settings();
                self.notice = Some(format!("Deleted custom format {name}."));
            }
            Ok(false) => self.notice = Some(format!("{name} is not a custom format.")),
            Err(e) => self.notice = Some(format!("Could not delete {name}: {e}")),
        }
        self.enter_custom_formats();
    }

    fn enter_read_flow(&mut self) {
        if !self.gw_ready() {
            return;
        }
        if self.formats.is_empty() {
            self.formats = formats::list_formats();
        }
        if self.formats.is_empty() {
            self.notice = Some("Could not read the format list from gw.".to_string());
            return;
        }
        self.batch = None;
        self.flow = Flow::Read;
        self.format_filter.clear();
        self.format_state.select(Some(0));
        self.screen = Screen::FormatPicker;
    }

    fn enter_write_flow(&mut self) {
        if !self.gw_ready() {
            return;
        }
        self.bwrite = None;
        // Import any files dropped into the store (or present after a relocation)
        // so the write picker isn't empty just because the Library screen hasn't
        // been opened since — but do it in the background, never blocking here.
        self.start_indexing();
        let _ = self.reload_library();
        // Only bail out when the library is genuinely empty *and* nothing is being
        // indexed; otherwise open the picker, which fills in as the scan lands.
        if self.library.is_empty() && self.index_job.is_none() {
            self.notice = Some("No images in your library to write.".to_string());
            return;
        }
        self.flow = Flow::Write;
        self.write_erase = false;
        // Start the write picker at the top of the store's folder tree.
        self.write_subpath = PathBuf::new();
        self.write_state.select(Some(0));
        self.screen = Screen::WriteSource;
    }

    /// Library entries matching the current filter (name / format / system / tag).
    fn lib_base(&self) -> PathBuf {
        self.core.paths.library_dir.join(&self.lib_subpath)
    }

    /// Every ancestor directory of a catalogued item, under the library root.
    /// A folder in this set is known to lead to at least one image, so it's worth
    /// showing in the folder view (unlike unpacked tool folders full of `.dll`s).
    fn catalogued_dirs(&self) -> HashSet<PathBuf> {
        let root = self.core.paths.library_dir.as_path();
        let mut dirs = HashSet::new();
        for item in &self.library {
            let mut cur = Path::new(&item.path).parent();
            while let Some(dir) = cur {
                if !dir.starts_with(root) || dir == root {
                    break;
                }
                dirs.insert(dir.to_path_buf());
                cur = dir.parent();
            }
        }
        dirs
    }

    /// Folder-aware rows for the current directory: `..`, sub-folders, then the
    /// media files that live directly in this folder (respecting the filter).
    pub fn library_rows(&self) -> Vec<LibRow> {
        self.library_rows_at(&self.lib_subpath, &self.lib_filter)
    }

    /// Rows for the folder-aware library view at an arbitrary `subpath`, filtered
    /// by `filter`. Shared by the Library screen (its `lib_subpath`) and the write
    /// picker (its own `write_subpath`), so both navigate the same folder tree.
    pub fn library_rows_at(&self, subpath: &Path, filter: &str) -> Vec<LibRow> {
        let base = self.core.paths.library_dir.join(subpath);
        let mut rows = Vec::new();
        if !subpath.as_os_str().is_empty() {
            rows.push(LibRow::Parent);
        }

        let at_root = subpath.as_os_str().is_empty();
        // Show every real sub-folder (not just ones that already contain
        // catalogued images) so nothing is ever hidden — e.g. a folder whose
        // images haven't been indexed yet, or one holding formats we don't
        // recognise. We still skip hidden dotfolders (`.git`, `.venv`, …) and the
        // app's own `originals/` backup folder at the store root.
        let mut folders: Vec<String> = Vec::new();
        if let Ok(read) = std::fs::read_dir(&base) {
            for entry in read.flatten() {
                if entry.path().is_dir() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if name.starts_with('.') {
                        continue;
                    }
                    if at_root && name == "originals" {
                        continue;
                    }
                    folders.push(name);
                }
            }
        }
        folders.sort_by_key(|s| s.to_lowercase());
        rows.extend(folders.into_iter().map(LibRow::Folder));

        let needle = filter.to_lowercase();
        for item in &self.library {
            if Path::new(&item.path).parent() != Some(base.as_path()) {
                continue;
            }
            // A KryoFlux capture is one `.raw` file per track/side; show only the
            // track-0/side-0 file (browsing it decodes the whole disk via hxcfe)
            // and hide the rest so one disk isn't dozens of rows.
            if is_hidden_flux_track(&item_file_name(item)) {
                continue;
            }
            if !needle.is_empty() {
                let name = item_file_name(item).to_lowercase();
                let hit = name.contains(&needle)
                    || item.format.as_deref().unwrap_or("").to_lowercase().contains(&needle)
                    || item.tags.iter().any(|t| t.to_lowercase().contains(&needle));
                if !hit {
                    continue;
                }
            }
            rows.push(LibRow::File(item.id));
        }
        rows
    }

    fn selected_row(&self) -> Option<LibRow> {
        self.lib_state
            .selected()
            .and_then(|i| self.library_rows().into_iter().nth(i))
    }

    /// The catalogued file under the cursor, if the cursor is on a file.
    fn selected_file(&self) -> Option<MediaItem> {
        match self.selected_row()? {
            LibRow::File(id) => self.library.iter().find(|it| it.id == id).cloned(),
            _ => None,
        }
    }

    fn selected_library(&self) -> Option<(i64, String, String)> {
        self.selected_file()
            .map(|it| (it.id, it.path.clone(), item_file_name(&it)))
    }

    /// Filename of the highlighted file (empty if the cursor is on a folder).
    pub fn selected_name(&self) -> String {
        self.selected_file()
            .map(|it| item_file_name(&it))
            .unwrap_or_default()
    }

    /// Act on the highlighted row: descend into a folder or go up via `..`.
    fn library_open_selected(&mut self) {
        match self.selected_row() {
            Some(LibRow::Parent) => {
                self.lib_subpath.pop();
                self.lib_filter.clear();
                self.lib_state.select(Some(0));
            }
            Some(LibRow::Folder(name)) => {
                self.lib_subpath.push(name);
                self.lib_filter.clear();
                self.lib_state.select(Some(0));
            }
            _ => {}
        }
    }

    fn on_library_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        if self.lib_filtering {
            match code {
                KeyCode::Enter | KeyCode::Esc | KeyCode::Down => self.lib_filtering = false,
                KeyCode::Backspace => {
                    self.lib_filter.pop();
                    self.clamp_lib_selection();
                }
                KeyCode::Char(c) if is_typing(mods) => {
                    self.lib_filter.push(c);
                    self.clamp_lib_selection();
                }
                _ => {}
            }
            return;
        }

        match code {
            KeyCode::Char('q') => self.screen = Screen::Menu,
            KeyCode::Esc => {
                if !self.lib_filter.is_empty() {
                    self.lib_filter.clear();
                    self.clamp_lib_selection();
                } else if self.lib_subpath.as_os_str().is_empty() {
                    self.screen = Screen::Menu;
                } else {
                    self.lib_subpath.pop();
                    self.lib_state.select(Some(0));
                }
            }
            KeyCode::Backspace | KeyCode::Left => {
                if !self.lib_subpath.as_os_str().is_empty() {
                    self.lib_subpath.pop();
                    self.lib_state.select(Some(0));
                }
            }
            KeyCode::Enter | KeyCode::Right => self.library_open_selected(),
            KeyCode::Char('/') => self.lib_filtering = true,
            // `m` moves the selected file into a folder (the picker also offers
            // "new folder…"); `a` adds a folder here. Shift+M still moves too, for
            // anyone used to the old binding (terminals send `M` or `m`+SHIFT).
            KeyCode::Char('M') | KeyCode::Char('m') => self.enter_library_move(),
            KeyCode::Char('a') => {
                self.folder_input.set(String::new());
                self.move_then_create = false;
                self.screen = Screen::NewFolder;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                let n = self.library_rows().len();
                move_list(&mut self.lib_state, n, -1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let n = self.library_rows().len();
                move_list(&mut self.lib_state, n, 1);
            }
            KeyCode::Char('v') => self.verify_selected(),
            KeyCode::Char('b') => self.start_browse(),
            KeyCode::Char('c') => self.start_convert(),
            KeyCode::Char('g') => self.start_gotek(),
            KeyCode::Char('f') => self.reformat_selected(),
            KeyCode::Char('d') => {
                if self.selected_file().is_some() {
                    self.delete_file = false;
                    self.screen = Screen::LibraryConfirmDelete;
                }
            }
            KeyCode::Char('r') => {
                if let Some((_, _, name)) = self.selected_library() {
                    self.rename_input.set(name);
                    self.screen = Screen::LibraryRename;
                }
            }
            KeyCode::Char('n') => {
                if let Some(item) = self.selected_file() {
                    self.notes_id = item.id;
                    self.notes_input.set(item.notes.clone().unwrap_or_default());
                    self.screen = Screen::EditNotes;
                }
            }
            KeyCode::Char('h') => {
                if let Some(item) = self.selected_file() {
                    let name = item_file_name(&item);
                    self.open_hex(&PathBuf::from(item.path), name, Screen::Library, None);
                }
            }
            _ => {}
        }
    }

    fn on_new_folder_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        match code {
            KeyCode::Esc => {
                // Back to where we came from: the move picker, or the library.
                self.screen = if std::mem::take(&mut self.move_then_create) {
                    Screen::LibraryMove
                } else {
                    Screen::Library
                };
            }
            KeyCode::Enter => self.do_create_folder(),
            _ => edit_input(&mut self.folder_input, code, mods),
        }
    }

    fn do_create_folder(&mut self) {
        let name = self.folder_input.text().trim().replace(['/', '\\'], "_");
        // Came from the move picker's "new folder…" row? Then the point of the
        // folder is to receive the file being moved.
        let from_move = std::mem::take(&mut self.move_then_create);
        if name.is_empty() {
            self.screen = if from_move { Screen::LibraryMove } else { Screen::Library };
            return;
        }
        // From the move picker, the new folder goes in the level being viewed.
        let base = if from_move { self.move_dir.clone() } else { self.lib_base() };
        let path = base.join(&name);
        match std::fs::create_dir_all(&path) {
            Ok(()) => {
                self.notice = Some(format!("Created folder “{name}”"));
                if from_move && self.move_purpose == MovePurpose::BatchFolder {
                    self.batch_folder_chosen(path);
                    return;
                }
                if from_move {
                    self.move_targets = vec![path];
                    self.move_state.select(Some(0));
                    self.do_move();
                    return;
                }
            }
            Err(err) => {
                self.notice = Some(format!("Could not create folder: {err}"));
                if from_move {
                    self.screen = Screen::LibraryMove;
                    return;
                }
            }
        }
        self.screen = Screen::Library;
    }

    /// Load a file's bytes into the hex viewer (capped so huge images are safe).
    /// Pass `edit = Some(entry)` to make it an editable file-in-image whose bytes
    /// are written back through the driver on save; `None` is a read-only view.
    fn open_hex(&mut self, path: &Path, title: String, return_to: Screen, edit: Option<FileEntry>) {
        const MAX: usize = 32 * 1024 * 1024;
        match std::fs::read(path) {
            Ok(mut data) => {
                data.truncate(MAX);
                self.hex_data = data;
                self.hex_offset = 0;
                self.hex_title = title;
                self.hex_return = return_to;
                self.hex_cursor = 0;
                self.hex_nibble = false;
                self.hex_ascii = false;
                self.hex_edit = false;
                self.hex_dirty = false;
                self.hex_confirm_discard = false;
                self.hex_entry = edit;
                self.hex_temp = path.to_path_buf();
                self.screen = Screen::HexView;
            }
            Err(err) => self.notice = Some(format!("Could not read file: {err}")),
        }
    }

    /// Whether the current hex view can be edited (a file-in-image, not a raw
    /// image). Used by the UI to show the edit affordance.
    pub fn hex_editable(&self) -> bool {
        self.hex_entry.is_some()
    }

    // --- format-preserving text editor ----------------------------------

    /// Open a file-in-image for text editing. Decodes with the codec for the
    /// image's filesystem (v1: raw/Latin-1), remembering line-ending + trailing
    /// state so an unedited save is byte-identical.
    fn open_text(&mut self, path: &Path, title: String, entry: FileEntry) {
        const MAX: usize = 8 * 1024 * 1024;
        let mut bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(err) => {
                self.notice = Some(format!("Could not read file: {err}"));
                return;
            }
        };
        bytes.truncate(MAX);
        let fs = self.browse_driver;
        // A Commodore program file is tokenised BASIC, not text — showing raw
        // bytes is line-link/token noise. When it parses as BASIC, show a
        // read-only LISTing instead; otherwise fall back to the text editor.
        let listing = (fs == FsKind::Cbm)
            .then(|| gwm_core::cbm_basic::detokenize(&bytes))
            .flatten();
        let (lines, eol, trailing, readonly, title) = match listing {
            Some(text) => (
                text.lines().map(|l| l.chars().collect()).collect(),
                gwm_core::textedit::Eol::Lf,
                true,
                true,
                format!("{title}  ·  BASIC listing (read-only)"),
            ),
            None => {
                let doc =
                    gwm_core::textedit::TextDoc::open(&bytes, gwm_core::textedit::codec_for_fs(fs));
                let lines = doc.lines.iter().map(|l| l.chars().collect()).collect();
                (lines, doc.eol(), doc.trailing_newline(), false, title)
            }
        };
        self.text_readonly = readonly;
        self.text_lines = lines;
        if self.text_lines.is_empty() {
            self.text_lines.push(Vec::new());
        }
        self.text_eol = eol;
        self.text_trailing = trailing;
        self.text_fs = fs;
        self.text_title = title;
        self.text_return = Screen::Browse;
        self.text_row = 0;
        self.text_col = 0;
        self.text_scroll = 0;
        self.text_dirty = false;
        self.text_confirm_discard = false;
        self.text_entry = Some(entry);
        self.text_temp = path.to_path_buf();
        self.screen = Screen::TextEdit;
    }

    fn on_text_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        if mods.contains(KeyModifiers::CONTROL) {
            if code == KeyCode::Char('s') && !self.text_readonly {
                self.text_save();
            }
            return;
        }
        // Any key other than Esc disarms the "second Esc discards" prompt.
        if code != KeyCode::Esc {
            self.text_confirm_discard = false;
        }
        let last = self.text_lines.len().saturating_sub(1);
        match code {
            KeyCode::Esc => {
                if self.text_dirty && !self.text_confirm_discard {
                    self.text_confirm_discard = true;
                    self.notice =
                        Some("Unsaved changes — Esc again to discard, Ctrl-S to save.".to_string());
                } else {
                    self.text_confirm_discard = false;
                    self.screen = self.text_return;
                }
            }
            KeyCode::Up => {
                if self.text_row > 0 {
                    self.text_row -= 1;
                    self.text_col = self.text_col.min(self.text_lines[self.text_row].len());
                }
            }
            KeyCode::Down => {
                if self.text_row < last {
                    self.text_row += 1;
                    self.text_col = self.text_col.min(self.text_lines[self.text_row].len());
                }
            }
            KeyCode::Left => {
                if self.text_col > 0 {
                    self.text_col -= 1;
                } else if self.text_row > 0 {
                    self.text_row -= 1;
                    self.text_col = self.text_lines[self.text_row].len();
                }
            }
            KeyCode::Right => {
                if self.text_col < self.text_lines[self.text_row].len() {
                    self.text_col += 1;
                } else if self.text_row < last {
                    self.text_row += 1;
                    self.text_col = 0;
                }
            }
            KeyCode::Home => self.text_col = 0,
            KeyCode::End => self.text_col = self.text_lines[self.text_row].len(),
            KeyCode::PageUp => {
                let step = self.text_rows.max(1);
                self.text_row = self.text_row.saturating_sub(step);
                self.text_col = self.text_col.min(self.text_lines[self.text_row].len());
            }
            KeyCode::PageDown => {
                let step = self.text_rows.max(1);
                self.text_row = (self.text_row + step).min(last);
                self.text_col = self.text_col.min(self.text_lines[self.text_row].len());
            }
            KeyCode::Enter if !self.text_readonly => {
                let tail = self.text_lines[self.text_row].split_off(self.text_col);
                self.text_lines.insert(self.text_row + 1, tail);
                self.text_row += 1;
                self.text_col = 0;
                self.text_dirty = true;
            }
            KeyCode::Backspace if !self.text_readonly => {
                if self.text_col > 0 {
                    self.text_lines[self.text_row].remove(self.text_col - 1);
                    self.text_col -= 1;
                    self.text_dirty = true;
                } else if self.text_row > 0 {
                    let cur = self.text_lines.remove(self.text_row);
                    self.text_row -= 1;
                    self.text_col = self.text_lines[self.text_row].len();
                    self.text_lines[self.text_row].extend(cur);
                    self.text_dirty = true;
                }
            }
            KeyCode::Delete if !self.text_readonly => {
                if self.text_col < self.text_lines[self.text_row].len() {
                    self.text_lines[self.text_row].remove(self.text_col);
                    self.text_dirty = true;
                } else if self.text_row < last {
                    let next = self.text_lines.remove(self.text_row + 1);
                    self.text_lines[self.text_row].extend(next);
                    self.text_dirty = true;
                }
            }
            KeyCode::Tab if !self.text_readonly => {
                self.text_lines[self.text_row].insert(self.text_col, '\t');
                self.text_col += 1;
                self.text_dirty = true;
            }
            KeyCode::Char(c) if is_typing(mods) && !self.text_readonly => {
                self.text_lines[self.text_row].insert(self.text_col, c);
                self.text_col += 1;
                self.text_dirty = true;
            }
            _ => {}
        }
        self.keep_text_cursor_visible();
    }

    /// Adjust the scroll so the cursor row stays within the last-rendered window.
    fn keep_text_cursor_visible(&mut self) {
        if self.text_row < self.text_scroll {
            self.text_scroll = self.text_row;
        }
        let rows = self.text_rows.max(1);
        if self.text_row >= self.text_scroll + rows {
            self.text_scroll = self.text_row + 1 - rows;
        }
    }

    /// Re-encode the buffer (preserving EOL + trailing newline via the codec) and
    /// write it back into the image through the same path the hex editor uses.
    fn text_save(&mut self) {
        let Some(entry) = self.text_entry.clone() else {
            return;
        };
        if !self.text_dirty {
            self.notice = Some("No changes to save.".to_string());
            return;
        }
        if let Err(err) = self.backup_original(&entry) {
            self.notice = Some(format!("Could not stash original: {err}"));
            return;
        }
        let lines: Vec<String> = self
            .text_lines
            .iter()
            .map(|cs| cs.iter().collect())
            .collect();
        let doc = gwm_core::textedit::TextDoc::from_parts(lines, self.text_eol, self.text_trailing);
        let bytes = doc.to_bytes(gwm_core::textedit::codec_for_fs(self.text_fs));
        if let Err(err) = std::fs::write(&self.text_temp, &bytes) {
            self.notice = Some(format!("Could not write temp file: {err}"));
            return;
        }
        match self.write_back(&entry, &self.text_temp.clone()) {
            Ok(()) => {
                self.text_dirty = false;
                self.text_confirm_discard = false;
                self.browse_originals.insert(entry.name.clone());
                self.after_image_modified();
                self.notice = Some(format!("Saved {} back into the image.", entry.name));
            }
            Err(err) => self.notice = Some(format!("Save failed: {err}")),
        }
    }

    fn hex_last_line(&self) -> usize {
        let len = self.hex_data.len();
        if len == 0 {
            0
        } else {
            (len - 1) / 16 * 16
        }
    }

    fn on_hex_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        // Ctrl-S saves an edited file-in-image, whatever the current sub-mode.
        if self.hex_edit && mods.contains(KeyModifiers::CONTROL) && code == KeyCode::Char('s') {
            self.hex_save();
            return;
        }
        if self.hex_edit {
            self.on_hex_edit_key(code);
        } else {
            self.on_hex_view_key(code);
        }
    }

    /// Read-only scrolling mode (also the mode for raw-image views).
    fn on_hex_view_key(&mut self, code: KeyCode) {
        let last = self.hex_last_line();
        match code {
            KeyCode::Esc | KeyCode::Char('q') => self.screen = self.hex_return,
            KeyCode::Up | KeyCode::Char('k') => self.hex_offset = self.hex_offset.saturating_sub(16),
            KeyCode::Down | KeyCode::Char('j') => {
                self.hex_offset = (self.hex_offset + 16).min(last)
            }
            KeyCode::PageUp => self.hex_offset = self.hex_offset.saturating_sub(16 * 16),
            KeyCode::PageDown => self.hex_offset = (self.hex_offset + 16 * 16).min(last),
            KeyCode::Home => self.hex_offset = 0,
            KeyCode::End => self.hex_offset = last,
            // Only files-in-images can be edited; raw-image views stay read-only.
            KeyCode::Char('e') if self.hex_entry.is_some() && !self.hex_data.is_empty() => {
                self.hex_edit = true;
                self.hex_confirm_discard = false;
                self.hex_cursor = self.hex_cursor.min(self.hex_data.len() - 1);
                self.hex_nibble = false;
                self.notice = Some(
                    "Edit mode — type hex over bytes, Ctrl-S saves, Esc leaves.".to_string(),
                );
                self.hex_ensure_visible();
            }
            _ => {}
        }
    }

    /// Overtype editing: hex digits overwrite the byte under the cursor; the file
    /// length never changes (write-over only).
    fn on_hex_edit_key(&mut self, code: KeyCode) {
        let len = self.hex_data.len();
        if len == 0 {
            self.hex_edit = false;
            return;
        }
        match code {
            KeyCode::Esc => {
                if self.hex_dirty && !self.hex_confirm_discard {
                    self.hex_confirm_discard = true;
                    self.notice =
                        Some("Unsaved edits — Ctrl-S to save, Esc again to discard.".to_string());
                } else {
                    // Leave edit mode back to plain viewing (keeps unsaved buffer
                    // only if they re-enter; discarding here means the temp still
                    // holds saved bytes, the in-memory buffer is dropped on exit).
                    self.hex_edit = false;
                    self.hex_confirm_discard = false;
                    self.screen = self.hex_return;
                }
            }
            KeyCode::Left => {
                self.hex_nibble = false;
                self.hex_cursor = self.hex_cursor.saturating_sub(1);
                self.hex_ensure_visible();
            }
            KeyCode::Right => {
                self.hex_nibble = false;
                self.hex_cursor = (self.hex_cursor + 1).min(len - 1);
                self.hex_ensure_visible();
            }
            KeyCode::Up => {
                self.hex_cursor = self.hex_cursor.saturating_sub(16);
                self.hex_ensure_visible();
            }
            KeyCode::Down => {
                if self.hex_cursor + 16 < len {
                    self.hex_cursor += 16;
                }
                self.hex_ensure_visible();
            }
            KeyCode::Home => {
                self.hex_cursor -= self.hex_cursor % 16;
                self.hex_nibble = false;
                self.hex_ensure_visible();
            }
            KeyCode::End => {
                self.hex_cursor = (self.hex_cursor - self.hex_cursor % 16 + 15).min(len - 1);
                self.hex_nibble = false;
                self.hex_ensure_visible();
            }
            KeyCode::PageUp => {
                let step = self.hex_rows.max(1) * 16;
                self.hex_cursor = self.hex_cursor.saturating_sub(step);
                self.hex_ensure_visible();
            }
            KeyCode::PageDown => {
                let step = self.hex_rows.max(1) * 16;
                self.hex_cursor = (self.hex_cursor + step).min(len - 1);
                self.hex_ensure_visible();
            }
            KeyCode::Tab | KeyCode::BackTab => {
                self.hex_ascii = !self.hex_ascii;
                self.hex_nibble = false;
            }
            // ASCII column: any printable character overwrites the byte.
            KeyCode::Char(c) if self.hex_ascii && (0x20..0x7f).contains(&(c as u32)) => {
                self.hex_data[self.hex_cursor] = c as u8;
                self.hex_dirty = true;
                self.hex_confirm_discard = false;
                if self.hex_cursor + 1 < len {
                    self.hex_cursor += 1;
                }
                self.hex_ensure_visible();
            }
            // Hex column: hex digits overwrite one nibble at a time.
            KeyCode::Char(c) if !self.hex_ascii && c.is_ascii_hexdigit() => {
                let nib = (c.to_digit(16).unwrap()) as u8;
                let byte = &mut self.hex_data[self.hex_cursor];
                if self.hex_nibble {
                    *byte = (*byte & 0xf0) | nib;
                    // Low nibble done: advance to the next byte's high nibble.
                    self.hex_nibble = false;
                    if self.hex_cursor + 1 < len {
                        self.hex_cursor += 1;
                    }
                } else {
                    *byte = (*byte & 0x0f) | (nib << 4);
                    self.hex_nibble = true;
                }
                self.hex_dirty = true;
                self.hex_confirm_discard = false;
                self.hex_ensure_visible();
            }
            _ => {}
        }
    }

    /// Scroll `hex_offset` so the cursor row is within the visible window.
    fn hex_ensure_visible(&mut self) {
        let rows = self.hex_rows.max(1);
        let cur_line = self.hex_cursor / 16 * 16;
        if cur_line < self.hex_offset {
            self.hex_offset = cur_line;
        } else if cur_line >= self.hex_offset + rows * 16 {
            self.hex_offset = cur_line - (rows - 1) * 16;
        }
    }

    /// Write the edited buffer back into the image (delete + re-insert the same
    /// name), stashing a pristine copy the first time so it can be restored.
    fn hex_save(&mut self) {
        let Some(entry) = self.hex_entry.clone() else {
            return;
        };
        if !self.hex_dirty {
            self.notice = Some("No changes to save.".to_string());
            return;
        }
        // Stash the pristine original once, before the first write-back lands.
        if let Err(err) = self.backup_original(&entry) {
            self.notice = Some(format!("Could not stash original: {err}"));
            return;
        }
        // Persist the edited bytes to the temp file the driver inserts from.
        if let Err(err) = std::fs::write(&self.hex_temp, &self.hex_data) {
            self.notice = Some(format!("Could not write temp file: {err}"));
            return;
        }
        match self.write_back(&entry, &self.hex_temp.clone()) {
            Ok(()) => {
                self.hex_dirty = false;
                self.hex_confirm_discard = false;
                self.browse_originals.insert(entry.name.clone());
                self.after_image_modified();
                self.notice = Some(format!("Saved {} back into the image.", entry.name));
            }
            Err(err) => self.notice = Some(format!("Save failed: {err}")),
        }
    }

    /// Replace `entry` in the current image with the bytes at `src` (same name).
    fn write_back(&self, entry: &FileEntry, src: &Path) -> Result<()> {
        let fs = self.browse_fs();
        // Some files can't survive a delete+insert (Commodore REL would become a
        // PRG and lose its side sectors). For those the driver overwrites the
        // existing bytes in place — the hex editor only overtypes, so the length
        // is unchanged and nothing else needs rebuilding.
        if let Some(res) = fs.overwrite(&self.browse_image, entry, src) {
            return res.map_err(Into::into);
        }
        // Preserve the original file type/attributes across the rewrite (e.g. the
        // Commodore driver keeps SEQ/USR from being flattened to PRG).
        let name = fs.rewrite_name(&self.browse_image, entry);
        // Delete-then-insert overwrites cleanly across cpmtools/mtools/c1541 and
        // lets each tool rebuild any filesystem metadata/checksums.
        let _ = fs.delete(&self.browse_image, entry);
        fs.insert(&self.browse_image, src, &name, entry.user)?;
        Ok(())
    }

    // --- pristine-original backups --------------------------------------

    /// Folder holding pristine copies of edited files, keyed by image id. Lives
    /// under the portable store dir so backups travel with the rest of the data.
    fn originals_dir(&self) -> PathBuf {
        self.core.paths.originals_dir().join(self.browse_id.to_string())
    }

    /// Where the pristine copy of `name` lives (may not exist yet).
    fn original_path(&self, name: &str) -> PathBuf {
        // Flatten any slashes so the filename can't escape the folder.
        self.originals_dir().join(safe_host_name(name))
    }

    /// Save a pristine copy of `entry` the first time it is edited. No-op if one
    /// already exists (so the "original" stays the truly first-seen bytes).
    fn backup_original(&self, entry: &FileEntry) -> std::io::Result<()> {
        let dest = self.original_path(&entry.name);
        if dest.exists() {
            return Ok(());
        }
        std::fs::create_dir_all(self.originals_dir())?;
        // The current temp file still holds the just-extracted (pristine) bytes
        // only before the first save; use the on-disk image as the source of
        // truth by extracting fresh into the backup path.
        match self.browse_fs().extract(&self.browse_image, entry, &dest) {
            Ok(()) => Ok(()),
            Err(e) => Err(std::io::Error::new(std::io::ErrorKind::Other, e.to_string())),
        }
    }

    /// Restore the selected file from its stored pristine original.
    fn restore_original(&mut self) {
        let Some(entry) = self.selected_entry() else {
            return;
        };
        let src = self.original_path(&entry.name);
        if !src.exists() {
            self.notice = Some(format!("No stored original for {}.", entry.name));
            return;
        }
        match self.write_back(&entry, &src.clone()) {
            Ok(()) => {
                // Restoring returns the file to pristine; drop the backup so a
                // future edit re-captures a fresh original.
                let _ = std::fs::remove_file(&src);
                self.browse_originals.remove(&entry.name);
                self.after_image_modified();
                self.notice = Some(format!("Restored {} from original.", entry.name));
            }
            Err(err) => self.notice = Some(format!("Restore failed: {err}")),
        }
        self.open_browser();
    }

    /// Populate `browse_originals` from the backup folder for this image.
    fn load_originals(&mut self) {
        self.browse_originals.clear();
        if let Ok(rd) = std::fs::read_dir(self.originals_dir()) {
            for e in rd.flatten() {
                if let Some(n) = e.file_name().to_str() {
                    self.browse_originals.insert(n.to_string());
                }
            }
        }
    }

    fn on_edit_notes_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        match code {
            KeyCode::Esc => self.screen = Screen::Library,
            KeyCode::Enter => {
                let notes = self.notes_input.text().trim().to_string();
                let value = if notes.is_empty() { None } else { Some(notes.as_str()) };
                let _ = self.core.catalog.update_notes(self.notes_id, value);
                let _ = self.reload_library();
                self.notice = Some("Notes saved.".to_string());
                self.screen = Screen::Library;
            }
            _ => edit_input(&mut self.notes_input, code, mods),
        }
    }

    fn clamp_lib_selection(&mut self) {
        let len = self.library_rows().len();
        if len == 0 {
            self.lib_state.select(None);
            return;
        }
        let current = self.lib_state.selected().unwrap_or(0).min(len - 1);
        self.lib_state.select(Some(current));
    }

    fn verify_selected(&mut self) {
        if let Some(item) = self.selected_file() {
            let result = check_integrity(&item);
            self.verify_results.insert(item.id, result);
            self.notice = Some(format!("Integrity: {}", result.label()));
        }
    }

    fn on_library_delete_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('q') => self.screen = Screen::Library,
            KeyCode::Char('f') => self.delete_file = !self.delete_file,
            KeyCode::Char('y') | KeyCode::Char('Y') => self.do_delete(),
            _ => {}
        }
    }

    fn do_delete(&mut self) {
        if let Some((id, path, name)) = self.selected_library() {
            let _ = self.core.catalog.delete(id);
            if self.delete_file {
                let _ = std::fs::remove_file(&path);
            }
            self.verify_results.remove(&id);
            let _ = self.reload_library();
            self.clamp_lib_selection();
            self.notice = Some(format!("Removed “{name}” from the library"));
        }
        self.screen = Screen::Library;
    }

    fn on_library_rename_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        if code == KeyCode::Esc {
            self.screen = Screen::Library;
        } else if code == KeyCode::Enter {
            self.do_rename();
        } else {
            edit_input(&mut self.rename_input, code, mods);
        }
    }

    fn do_rename(&mut self) {
        let new_name = self.rename_input.text().trim().replace('/', "_");
        if new_name.is_empty() {
            self.notice = Some("Name cannot be empty.".to_string());
            self.screen = Screen::Library;
            return;
        }
        if let Some((id, old_path, _)) = self.selected_library() {
            let old = PathBuf::from(&old_path);
            let dir = old
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| self.core.paths.library_dir.clone());
            let new_path = dir.join(&new_name);
            if new_path.exists() {
                self.notice = Some("A file with that name already exists.".to_string());
            } else {
                match std::fs::rename(&old, &new_path) {
                    Ok(()) => {
                        let _ = self.core.catalog.update_path(id, &new_path.to_string_lossy());
                        let _ = self.reload_library();
                        self.notice = Some(format!("Renamed to “{new_name}”"));
                    }
                    Err(err) => self.notice = Some(format!("Rename failed: {err}")),
                }
            }
        }
        self.screen = Screen::Library;
    }

    /// Sub-folders of `dir` a file may be moved into, sorted by name: folders
    /// that lead to catalogued images or are empty. Foreign tool/junk folders are
    /// hidden, as in the library view, and so are dot-folders and `originals/`.
    fn move_children(&self, dir: &Path, image_dirs: &HashSet<PathBuf>) -> Vec<PathBuf> {
        let root = self.core.paths.library_dir.as_path();
        let Ok(read) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut out: Vec<PathBuf> = read
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                if !path.is_dir() {
                    return None;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') || (dir == root && name == "originals") {
                    return None;
                }
                (image_dirs.contains(&path) || dir_is_empty(&path)).then_some(path)
            })
            .collect();
        out.sort_by_key(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy().to_lowercase())
                .unwrap_or_default()
        });
        out
    }

    /// Show one level of the move picker: `dir` itself first ("this folder"),
    /// then its sub-folders. Re-selects `select` if it is on this level (coming
    /// back up lands on the folder you just left), else the first sub-folder.
    fn load_move_level(&mut self, dir: PathBuf, select: Option<&Path>) {
        let image_dirs = self.catalogued_dirs();
        let children = self.move_children(&dir, &image_dirs);
        let has_children: Vec<bool> = std::iter::once(false)
            .chain(
                children
                    .iter()
                    .map(|c| !self.move_children(c, &image_dirs).is_empty()),
            )
            .collect();
        self.move_has_children = has_children;
        self.move_targets = std::iter::once(dir.clone()).chain(children).collect();
        let idx = select
            .and_then(|s| self.move_targets.iter().position(|p| p == s))
            .unwrap_or(if self.move_targets.len() > 1 { 1 } else { 0 });
        self.move_state.select(Some(idx));
        self.move_dir = dir;
    }

    /// The folder the file being moved is in now.
    fn move_current_dir(&self) -> Option<PathBuf> {
        self.move_item
            .as_ref()
            .and_then(|(_, path, _)| Path::new(path).parent().map(Path::to_path_buf))
    }

    /// Whether `dir` is where the file being moved already lives.
    pub fn move_is_current(&self, dir: &Path) -> bool {
        self.move_current_dir().as_deref() == Some(dir)
    }

    /// A folder's path for the picker's header: `⌂ store / HP-150 / Games`.
    pub fn move_path_display(&self, dir: &Path) -> String {
        match dir.strip_prefix(&self.core.paths.library_dir) {
            Ok(rel) => {
                let mut out = String::from("⌂ store");
                for part in rel.components() {
                    out.push_str(" / ");
                    out.push_str(&part.as_os_str().to_string_lossy());
                }
                out
            }
            Err(_) => dir.to_string_lossy().into_owned(),
        }
    }

    /// Whether the move picker is at the top of the store.
    pub fn move_at_root(&self) -> bool {
        self.move_dir == self.core.paths.library_dir
    }

    /// Human label for a destination folder: the store root, or its path relative
    /// to the root.
    fn move_target_label(&self, dir: &Path) -> String {
        match dir.strip_prefix(&self.core.paths.library_dir) {
            Ok(rel) if rel.as_os_str().is_empty() => "the store root".to_string(),
            Ok(rel) => format!("“{}”", rel.to_string_lossy()),
            Err(_) => dir.to_string_lossy().into_owned(),
        }
    }

    /// Name of the file being moved, for the move picker's header.
    pub fn move_item_name(&self) -> Option<&str> {
        self.move_item.as_ref().map(|(_, _, name)| name.as_str())
    }

    fn enter_library_move(&mut self) {
        let Some((id, path, name)) = self.selected_library() else {
            return;
        };
        // Start at the top of the store and let the user walk down into folders.
        // Even with no folders yet, the picker offers "new folder…".
        self.move_item = Some((id, path, name));
        self.move_purpose = MovePurpose::MoveFile;
        let root = self.core.paths.library_dir.clone();
        self.load_move_level(root, None);
        self.screen = Screen::LibraryMove;
    }

    fn on_library_move_key(&mut self, code: KeyCode) {
        // One extra row at the bottom of the picker: "+ new folder…" — except
        // when picking a folder to write *from*, where a new one is pointless.
        let new_row = self.move_purpose != MovePurpose::BatchWriteFolder;
        let count = self.move_targets.len() + usize::from(new_row);
        match code {
            KeyCode::Esc | KeyCode::Char('q') => {
                self.move_item = None;
                if self.move_purpose == MovePurpose::BatchFolder {
                    self.move_purpose = MovePurpose::MoveFile;
                    self.screen = Screen::BatchSetup;
                } else if self.move_purpose == MovePurpose::BatchWriteFolder {
                    self.move_purpose = MovePurpose::MoveFile;
                    self.screen = Screen::Menu;
                } else {
                    self.screen = Screen::Library;
                }
            }
            KeyCode::Up | KeyCode::Char('k') => move_list(&mut self.move_state, count, -1),
            KeyCode::Down | KeyCode::Char('j') => move_list(&mut self.move_state, count, 1),
            // Open the highlighted folder — even one with no sub-folders yet, so
            // a new folder can be made inside it ("new folder…" works per level).
            KeyCode::Right | KeyCode::Char('l') => {
                let row = self.move_state.selected().unwrap_or(0);
                if row > 0 && row < self.move_targets.len() {
                    if let Some(dir) = self.move_targets.get(row).cloned() {
                        self.load_move_level(dir, None);
                    }
                }
            }
            // Back up a level, landing on the folder we came out of.
            KeyCode::Left | KeyCode::Char('h') | KeyCode::Backspace => {
                if !self.move_at_root() {
                    let left = self.move_dir.clone();
                    if let Some(parent) = left.parent().map(Path::to_path_buf) {
                        self.load_move_level(parent, Some(&left));
                    }
                }
            }
            KeyCode::Enter => {
                if self.move_state.selected() == Some(self.move_targets.len()) {
                    // Make the destination right here, then move into it. For a
                    // batch, suggest the set's own name for its folder.
                    let suggestion = if self.move_purpose == MovePurpose::BatchFolder {
                        self.batch_name()
                    } else {
                        String::new()
                    };
                    self.folder_input.set(suggestion);
                    self.move_then_create = true;
                    self.screen = Screen::NewFolder;
                } else if self.move_purpose == MovePurpose::BatchFolder {
                    let chosen = self.move_state.selected().and_then(|i| self.move_targets.get(i)).cloned();
                    if let Some(dir) = chosen {
                        self.batch_folder_chosen(dir);
                    }
                } else if self.move_purpose == MovePurpose::BatchWriteFolder {
                    let chosen = self.move_state.selected().and_then(|i| self.move_targets.get(i)).cloned();
                    if let Some(dir) = chosen {
                        self.bwrite_folder_chosen(dir);
                    }
                } else {
                    self.do_move();
                }
            }
            _ => {}
        }
    }

    fn do_move(&mut self) {
        let Some((id, old_path, name)) = self.move_item.clone() else {
            self.screen = Screen::Library;
            return;
        };
        let Some(dest) = self
            .move_state
            .selected()
            .and_then(|i| self.move_targets.get(i))
            .cloned()
        else {
            self.screen = Screen::Library;
            return;
        };
        let old = PathBuf::from(&old_path);
        let new_path = dest.join(&name);
        if new_path == old {
            self.screen = Screen::Library;
            return;
        }
        if new_path.exists() {
            self.notice = Some("A file with that name already exists there.".to_string());
        } else {
            match std::fs::rename(&old, &new_path) {
                Ok(()) => {
                    let _ = self.core.catalog.update_path(id, &new_path.to_string_lossy());
                    // Don't leave the stale content sidecar behind in the old folder.
                    let _ = std::fs::remove_file(old.with_extension("txt"));
                    let _ = self.reload_library();
                    let label = self.move_target_label(&dest);
                    self.notice = Some(format!("Moved “{name}” to {label}"));
                }
                Err(err) => self.notice = Some(format!("Move failed: {err}")),
            }
        }
        self.move_item = None;
        self.screen = Screen::Library;
    }

    fn on_format_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        // Editing a format's label takes over the keyboard until Enter/Esc.
        if self.format_editing.is_some() {
            self.on_format_label_edit_key(code, mods);
            return;
        }
        match code {
            KeyCode::Esc => {
                self.screen = match self.flow {
                    // Backing out of a batch's format choice returns to its form.
                    Flow::Read if self.batch.take().is_some() => Screen::BatchSetup,
                    Flow::Read => Screen::Menu,
                    Flow::Write if self.bwrite.take().is_some() => Screen::BatchWriteSelect,
                    Flow::Write => Screen::WriteSource,
                    Flow::Decode | Flow::Convert => Screen::Library,
                    Flow::Identify => Screen::Menu,
                    Flow::DiskTest => Screen::TestMedia,
                };
                if matches!(self.flow, Flow::Decode | Flow::Convert) {
                    self.browse_master = None;
                }
            }
            // Ctrl+E: edit the selected format's label.
            KeyCode::Char('e') if mods.contains(KeyModifiers::CONTROL) => {
                self.begin_format_label_edit();
            }
            KeyCode::Up => {
                let n = self.filtered_formats().len();
                move_list(&mut self.format_state, n, -1);
            }
            KeyCode::Down => {
                let n = self.filtered_formats().len();
                move_list(&mut self.format_state, n, 1);
            }
            KeyCode::Backspace => {
                self.format_filter.pop();
                self.reset_format_selection();
            }
            KeyCode::Enter => {
                let choice = self
                    .format_state
                    .selected()
                    .and_then(|i| self.filtered_formats().get(i).map(|s| s.to_string()));
                if let Some(fmt) = choice {
                    self.record_recent_format(&fmt);
                    match self.flow {
                        // Decode the flux master with the chosen format and browse.
                        Flow::Decode => self.decode_and_open(&fmt),
                        // Decode the flux master into a permanent library image.
                        Flow::Convert => self.decode_to_library(&fmt),
                        // A scan never reaches the format picker.
                        Flow::Identify => {}
                        Flow::DiskTest => {
                            self.test_media_label = fmt.clone();
                            self.chosen_format = fmt;
                            self.choose_test_format();
                        }
                        // A batch write asks once for images with no known format.
                        Flow::Write if self.bwrite.is_some() => {
                            if let Some(b) = self.bwrite.as_mut() {
                                b.fallback_format = Some(fmt);
                            }
                            self.drive_index = self.default_drive_index();
                            self.screen = Screen::DrivePicker;
                        }
                        Flow::Read | Flow::Write => {
                            self.chosen_format = fmt;
                            self.drive_index = self.default_drive_index();
                            self.screen = Screen::DrivePicker;
                        }
                    }
                }
            }
            KeyCode::Char(c) if is_typing(mods) => {
                self.format_filter.push(c);
                self.reset_format_selection();
            }
            _ => {}
        }
    }

    /// Whether the format picker is currently choosing a decode format for a
    /// flux master (vs a read/write format). Used by the renderer.
    pub fn is_decode_flow(&self) -> bool {
        self.flow == Flow::Decode
    }

    fn reset_format_selection(&mut self) {
        let any = !self.filtered_formats().is_empty();
        self.format_state.select(any.then_some(0));
    }

    /// Open the label editor for the currently-selected format, pre-filled with
    /// its effective label.
    fn begin_format_label_edit(&mut self) {
        let Some(fmt) = self
            .format_state
            .selected()
            .and_then(|i| self.filtered_formats().get(i).map(|s| s.to_string()))
        else {
            return;
        };
        let mut input = TextInput::new();
        input.set(self.format_label(&fmt));
        self.format_editing = Some((fmt, input));
    }

    fn on_format_label_edit_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        match code {
            KeyCode::Esc => self.format_editing = None,
            KeyCode::Enter => {
                if let Some((fmt, input)) = self.format_editing.take() {
                    let text = input.text().trim().to_string();
                    let labels = &mut self.core.settings.format_labels;
                    // Empty, or matching the generated guess → drop the override.
                    if text.is_empty() || text == formats::describe_format(&fmt) {
                        labels.remove(&fmt);
                        self.notice = Some(format!("Reset {fmt} to its default label."));
                    } else {
                        labels.insert(fmt.clone(), text);
                        self.notice = Some(format!("Saved label for {fmt}."));
                    }
                    let _ = self.core.save_settings();
                }
            }
            _ => {
                if let Some((_, input)) = self.format_editing.as_mut() {
                    edit_input(input, code, mods);
                }
            }
        }
    }

    fn on_drive_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Esc | KeyCode::Backspace => {
                self.screen = match self.flow {
                    Flow::Read => Screen::FormatPicker,
                    Flow::Write if self.bwrite.take().is_some() => Screen::BatchWriteSelect,
                    Flow::Write => Screen::WriteSource,
                    Flow::Decode | Flow::Convert => Screen::Library,
                    Flow::Identify => Screen::Menu,
                    Flow::DiskTest => Screen::TestMedia,
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.drive_index = self.drive_index.checked_sub(1).unwrap_or(DRIVE_OPTIONS.len() - 1)
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.drive_index = (self.drive_index + 1) % DRIVE_OPTIONS.len()
            }
            KeyCode::Enter => {
                self.chosen_drive = DRIVE_OPTIONS[self.drive_index].0.to_string();
                match self.flow {
                    Flow::Read => {
                        // Pre-tick hard-sectors for known hard-sectored formats;
                        // seed the track range from the format's standard cylinder
                        // count (so the fields show real numbers, not "default"),
                        // clearing any override from a previous read.
                        self.read_hard_sectors = is_hard_sectored(&self.chosen_format);
                        self.read_opt_row = 0;
                        let cyls = formats::format_cylinders(&self.chosen_format);
                        self.read_track_start = cyls.map(|_| 0);
                        self.read_track_end = cyls.map(|c| c.saturating_sub(1));
                        self.read_double_step = false;
                        self.screen = Screen::ReadOptions;
                    }
                    Flow::Write if self.bwrite.is_some() => self.screen = Screen::BatchWritePrompt,
                    Flow::Write => self.screen = Screen::WriteConfirm,
                    // No format to choose for a scan: straight to reading.
                    Flow::Identify => self.start_identify(),
                    // A test erases the disk: always confirm first.
                    Flow::DiskTest => self.screen = Screen::TestConfirm,
                    // Decode/Convert never reach the drive picker.
                    Flow::Decode | Flow::Convert => {}
                }
            }
            _ => {}
        }
    }

    fn on_name_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        if code == KeyCode::Esc {
            self.screen = Screen::ReadOptions;
        } else if code == KeyCode::Enter {
            self.start_read();
        } else {
            edit_input(&mut self.name_input, code, mods);
        }
    }

    /// Rows on the read-options screen (in display order).
    const READ_OPT_ROWS: usize = 5; // hard-sectored, start, end, double-step, raw flux

    fn on_read_options_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Esc => self.screen = Screen::DrivePicker,
            KeyCode::Up | KeyCode::Char('k') => {
                self.read_opt_row =
                    self.read_opt_row.checked_sub(1).unwrap_or(Self::READ_OPT_ROWS - 1);
            }
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
                self.read_opt_row = (self.read_opt_row + 1) % Self::READ_OPT_ROWS;
            }
            KeyCode::Enter => {
                // A batch names its disks itself: straight to "insert disk 1".
                if self.batch.is_some() {
                    self.screen = Screen::BatchPrompt;
                    return;
                }
                let default = self.default_name();
                self.name_input.set(default);
                self.screen = Screen::NameInput;
            }
            _ => self.adjust_read_opt(code),
        }
    }

    /// Change the value on the selected read-options row.
    fn adjust_read_opt(&mut self, code: KeyCode) {
        let toggle = matches!(
            code,
            KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right | KeyCode::Char('x')
        );
        match self.read_opt_row {
            0 if toggle => self.read_hard_sectors = !self.read_hard_sectors,
            1 => adjust_track(&mut self.read_track_start, code),
            2 => adjust_track(&mut self.read_track_end, code),
            3 if toggle => self.read_double_step = !self.read_double_step,
            4 if toggle => self.read_raw_flux = !self.read_raw_flux,
            _ => {}
        }
    }

    /// Folder-aware rows for the write-source picker (the store's folder tree at
    /// `write_subpath`), the same view the Library screen shows.
    pub fn write_rows(&self) -> Vec<LibRow> {
        self.library_rows_at(&self.write_subpath, "")
    }

    fn write_selected_row(&self) -> Option<LibRow> {
        self.write_state
            .selected()
            .and_then(|i| self.write_rows().into_iter().nth(i))
    }

    fn on_write_source_key(&mut self, code: KeyCode) {
        let n = self.write_rows().len();
        match code {
            KeyCode::Esc | KeyCode::Char('q') => self.screen = Screen::Menu,
            KeyCode::Up | KeyCode::Char('k') => move_list(&mut self.write_state, n, -1),
            KeyCode::Down | KeyCode::Char('j') => move_list(&mut self.write_state, n, 1),
            KeyCode::Backspace | KeyCode::Left => {
                if self.write_subpath.as_os_str().is_empty() {
                    self.screen = Screen::Menu;
                } else {
                    self.write_subpath.pop();
                    self.write_state.select(Some(0));
                }
            }
            KeyCode::Right => {
                // Descend into a folder (but never "pick" a file on Right).
                match self.write_selected_row() {
                    Some(LibRow::Folder(name)) => {
                        self.write_subpath.push(name);
                        self.write_state.select(Some(0));
                    }
                    Some(LibRow::Parent) => {
                        self.write_subpath.pop();
                        self.write_state.select(Some(0));
                    }
                    _ => {}
                }
            }
            KeyCode::Enter => match self.write_selected_row() {
                Some(LibRow::Parent) => {
                    self.write_subpath.pop();
                    self.write_state.select(Some(0));
                }
                Some(LibRow::Folder(name)) => {
                    self.write_subpath.push(name);
                    self.write_state.select(Some(0));
                }
                Some(LibRow::File(id)) => self.pick_write_source(id),
                None => {}
            },
            _ => {}
        }
    }

    /// Commit the highlighted file as the write source and continue to the drive
    /// picker (or format picker if the image's format isn't known).
    fn pick_write_source(&mut self, id: i64) {
        let Some(item) = self.library.iter().find(|it| it.id == id).cloned() else {
            return;
        };
        self.chosen_source = PathBuf::from(&item.path);
        self.chosen_source_name = file_name(&self.chosen_source);
        self.write_diskdefs = None;
        self.write_note = None;
        let ext = Path::new(&item.path)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("");
        // A flux capture (.scp/.hfe/.raw) can be written two ways: raw (exact
        // playback, no --format) or re-encoded through a disk format. Let the
        // user choose rather than forcing a format. A sector container
        // (.td0/.imd) gets the same choice: "exact" there means hxcfe turns it
        // into an HFE first, keeping every sector as recorded — the only way to
        // write layouts no uniform format expresses (the HP-150's 17-sector
        // tracks) or to preserve the real sector IDs.
        if matches!(item.kind, MediaKind::Flux) || formats::needs_decode(ext) {
            self.write_flux_index = 0;
            self.screen = Screen::WriteFluxMode;
            return;
        }
        match item.format {
            Some(fmt) => {
                self.chosen_format = fmt;
                self.drive_index = 0;
                self.screen = Screen::DrivePicker;
            }
            None => self.open_write_format_picker(),
        }
    }

    /// Whether the chosen write source is a sector container (.td0/.imd) rather
    /// than raw flux or a plain image — the chooser words itself accordingly.
    pub fn write_source_is_container(&self) -> bool {
        self.chosen_source
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(formats::is_sector_container)
    }

    /// Exact copy of a container (.td0/.imd): hxcfe encodes it to an HFE, the
    /// HFE is probed for the real sector layout, and — when gw can express that
    /// layout — the container itself is written through a definition synthesized
    /// for it (every sector with a good CRC, gw verifying each track). Otherwise
    /// the HFE is played back, and any sectors that didn't survive the encode are
    /// reported on Done rather than hidden (hxcfe clips a long track 0, which on
    /// an HP-150 disk is the drive's track table). Returns false — with the user
    /// pointed at Tools or told why — if it can't proceed.
    fn stage_container_exact_copy(&mut self) -> bool {
        if !convert::hxcfe_available() {
            self.notice = Some(
                "An exact copy of a .td0/.imd needs HxC (hxcfe) — press Enter in Tools to install it."
                    .to_string(),
            );
            self.enter_tools();
            self.preselect_tool("hxcfe");
            return false;
        }
        let hfe = std::env::temp_dir().join(format!(
            "lubeshop-write-{}.hfe",
            safe_host_name(&self.chosen_source_name)
        ));
        if let Err(err) = convert::container_to_hfe(&self.chosen_source, &hfe) {
            self.notice = Some(format!("Could not convert {}: {err}", self.chosen_source_name));
            return false;
        }
        // Raw captures in the library can serve as layout references.
        let references: Vec<PathBuf> = self
            .library
            .iter()
            .filter(|it| {
                matches!(it.kind, MediaKind::Flux)
                    && Path::new(&it.path)
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("scp") || e.eq_ignore_ascii_case("hfe"))
            })
            .map(|it| PathBuf::from(&it.path))
            .collect();
        match gwm_core::layout::plan_exact_copy(&self.chosen_source, &hfe, &references) {
            Ok(gwm_core::layout::ExactCopy::GwDefinition { diskdefs, format, note }) => {
                self.chosen_format = format;
                self.write_diskdefs = Some(diskdefs);
                self.write_note = note;
            }
            Ok(gwm_core::layout::ExactCopy::RelaidHfe { hfe }) => {
                // Raw playback of a dummy-free re-lay; our read-back verifies it.
                self.chosen_source = hfe;
                self.chosen_format = String::new();
                self.write_diskdefs = None;
                self.write_note = None;
            }
            Ok(gwm_core::layout::ExactCopy::HfePlayback { hfe, lost }) => {
                self.chosen_source = hfe;
                self.chosen_format = String::new();
                self.write_diskdefs = None;
                self.write_note = (lost > 0).then(|| {
                    format!(
                        "{lost} sector{} of the image could not be reproduced (a long track 0 — on an HP-150 disk that is the drive's track table). This copy may not run.",
                        if lost == 1 { "" } else { "s" }
                    )
                });
            }
            Err(err) => {
                self.notice = Some(format!("Could not work out how to write {}: {err}", self.chosen_source_name));
                return false;
            }
        }
        true
    }

    fn open_write_format_picker(&mut self) {
        if self.formats.is_empty() {
            self.formats = formats::list_formats();
        }
        self.format_filter.clear();
        self.format_state.select(Some(0));
        self.screen = Screen::FormatPicker;
    }

    fn on_write_flux_mode_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Esc | KeyCode::Backspace | KeyCode::Char('q') => {
                self.screen = Screen::WriteSource
            }
            KeyCode::Up | KeyCode::Char('k') => self.write_flux_index = 0,
            KeyCode::Down | KeyCode::Char('j') => self.write_flux_index = 1,
            KeyCode::Enter => {
                if self.write_flux_index == 0 {
                    if self.write_source_is_container() {
                        // Sets chosen_format/diskdefs itself: gw with a matched
                        // definition when possible, else HFE playback.
                        if !self.stage_container_exact_copy() {
                            return;
                        }
                    } else {
                        // Raw flux: empty format → `gw write <file>` with no
                        // --format, an exact playback.
                        self.chosen_format = String::new();
                    }
                    self.drive_index = 0;
                    self.screen = Screen::DrivePicker;
                } else {
                    // Re-encode: pick a gw disk format to reconstruct clean flux.
                    self.open_write_format_picker();
                }
            }
            _ => {}
        }
    }

    fn on_write_confirm_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('q') => self.screen = Screen::WriteSource,
            KeyCode::Char('e') => self.write_erase = !self.write_erase,
            KeyCode::Char('y') | KeyCode::Char('Y') => self.start_write(),
            _ => {}
        }
    }

    fn on_done_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q') => {
                self.read_job = None;
                self.read_outcome = None;
                self.write_job = None;
                self.write_outcome = None;
                self.verify_job = None;
                self.verify_result = None;
                self.screen = Screen::Menu;
            }
            // After a read: export the sector-health map and pop it open.
            KeyCode::Char('v') | KeyCode::Char('m') => self.export_disk_map(),
            // After a write: retry the identical write (same source/format/drive/
            // erase) — handy for a bad disk you just want to swap and re-run.
            // `start_write` rebuilds the job from the retained selections.
            KeyCode::Char('r') | KeyCode::Char('R') if self.screen == Screen::WriteDone => {
                self.write_job = None;
                self.verify_result = None;
                self.start_write();
            }
            _ => {}
        }
    }

    /// Render the just-finished read's per-track recovery as a circular BMP
    /// "disk platter" next to the capture, then open it in the host's default
    /// image viewer (a TUI can't draw it in the terminal).
    fn export_disk_map(&mut self) {
        let (bmp_path, good, total) = match self.save_disk_map() {
            Ok(saved) => saved,
            Err(err) => {
                self.notice = Some(err);
                return;
            }
        };
        match open_in_viewer(&bmp_path) {
            Ok(()) => {
                self.notice =
                    Some(format!("Sector map ({good}/{total} sectors) opened in your image viewer."))
            }
            Err(err) => {
                self.notice = Some(format!(
                    "Wrote {} but couldn't open a viewer: {err}",
                    file_name(&bmp_path)
                ))
            }
        }
    }

    /// Write the just-finished read's sector map next to the capture
    /// (`DISK.img` → `DISK.readmap.bmp`). Returns the file and its good/total
    /// sector counts. Batch reads call this for every disk, since there is no
    /// result screen to press `v` on between disks.
    fn save_disk_map(&self) -> std::result::Result<(PathBuf, u32, u32), String> {
        let job = self.read_job.as_ref().ok_or_else(|| "No read to map.".to_string())?;
        if !job.has_track_health() {
            return Err("No per-track data to map for this read.".to_string());
        }
        let map = job.disk_map(file_name(&job.out_path));
        let (good, total) = map.totals();
        let bmp_path = job.out_path.with_extension("readmap.bmp");
        std::fs::write(&bmp_path, gwm_core::diskmap::render_bmp(&map))
            .map_err(|err| format!("Could not write the sector map: {err}"))?;
        Ok((bmp_path, good, total))
    }

    // --- read lifecycle --------------------------------------------------

    fn default_name(&self) -> String {
        // Raw flux capture goes to a `.scp` flux container; a decoded read uses the
        // format's sector-image extension.
        let ext = if self.read_raw_flux {
            "scp"
        } else {
            formats::default_extension(&self.chosen_format)
        };
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
        format!("{}-{stamp}.{ext}", self.chosen_format.replace('.', "_"))
    }

    /// The output filename for the read (typed name, or the timestamped default).
    fn read_out_name(&self) -> String {
        let name = self.name_input.text().trim().replace('/', "_");
        if name.is_empty() {
            self.default_name()
        } else {
            name
        }
    }

    /// The `--tracks` spec for the current read-options selection.
    fn read_tracks(&self) -> Option<String> {
        gwm_core::device::read_tracks_arg(
            &self.chosen_format,
            self.read_track_start,
            self.read_track_end,
            self.read_double_step,
        )
    }

    /// The full `gw read …` command the current selections will run — shown on
    /// the name screen for documentation / reproducibility.
    /// Where the read will be saved: a batch's `<name>-diskN` in its folder, or
    /// the typed/default name in the Library's current folder.
    fn read_out_path(&self) -> PathBuf {
        match &self.batch {
            Some(b) => batch_file_path(&b.dir, &b.name, b.next, &self.read_extension()),
            None => self.lib_base().join(self.read_out_name()),
        }
    }

    /// The file extension this read produces (flux capture or sector image).
    fn read_extension(&self) -> String {
        if self.read_raw_flux {
            "scp".to_string()
        } else {
            formats::default_extension(&self.chosen_format).to_string()
        }
    }

    pub fn read_command_preview(&self) -> String {
        let out = self.read_out_path();
        let args = gwm_core::device::build_read_args(
            &self.chosen_format,
            &self.chosen_drive,
            None,
            self.read_hard_sectors,
            self.read_raw_flux,
            self.read_tracks().as_deref(),
            &out.to_string_lossy(),
        );
        format!("gw {}", args.join(" "))
    }

    fn start_read(&mut self) {
        let out_path = self.read_out_path();
        if let Some(dir) = out_path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        // Push saved drive-timing tuning to the device before reading.
        let _ = gwm_core::device::apply_delays(&self.core.settings.tuning);
        let tracks = self.read_tracks();
        // TI-99 has no gw sector format — read via the HFE + xhm99 pipeline.
        if self.chosen_format == formats::TI99 {
            let name = file_name(&out_path);
            self.ti99_job = Some(Ti99Job::start(
                false,
                self.chosen_drive.clone(),
                out_path,
                name,
                tracks,
                false,
            ));
            self.ti99_outcome = None;
            self.screen = Screen::Ti99Transfer;
            return;
        }
        self.read_job = Some(ReadJob::start(
            self.chosen_format.clone(),
            self.chosen_drive.clone(),
            self.read_hard_sectors,
            self.read_raw_flux,
            tracks,
            out_path,
        ));
        self.read_outcome = None;
        self.screen = Screen::Reading;
    }

    /// Finish a TI-99 physical read/write: catalog the freshly-read `.dsk`, or
    /// report the write outcome.
    fn finalize_ti99(&mut self) {
        let Some(job) = self.ti99_job.as_ref() else {
            return;
        };
        let outcome = if job.write {
            if job.succeeded() {
                Ok(format!("Wrote “{}” to the disk", job.source_name))
            } else {
                Err(job
                    .failed
                    .clone()
                    .unwrap_or_else(|| "write did not complete".to_string()))
            }
        } else if job.succeeded() {
            let size = std::fs::metadata(&job.dsk).map(|m| m.len() as i64).unwrap_or(0);
            let item = NewMediaItem {
                kind: MediaKind::Image,
                path: job.dsk.to_string_lossy().into_owned(),
                format: Some(formats::TI99.to_string()),
                system: Some("TI-99/4A".to_string()),
                size_bytes: size,
                sha256: gwm_core::util::sha256_file(&job.dsk).ok(),
                source: Source::Device,
                remote_id: None,
                tags: self.batch_tags(),
                notes: self.batch_note(Some("read via HFE".to_string())),
                fs_format: None,
                fs_driver: Some(FsKind::Ti99.id().to_string()),
            };
            match self.core.catalog.insert(&item) {
                Ok(_) => Ok(file_name(&job.dsk)),
                Err(err) => Err(format!("read succeeded but cataloging failed: {err}")),
            }
        } else {
            let _ = std::fs::remove_file(&job.dsk);
            Err(job
                .failed
                .clone()
                .unwrap_or_else(|| "read did not complete".to_string()))
        };
        if outcome.is_ok() {
            let _ = self.reload_library();
        }
        let was_read = self.ti99_job.as_ref().is_some_and(|j| !j.write);
        if self.bwrite.is_some() && !was_read {
            let (ok, detail) = match &outcome {
                Ok(_) => (true, "written".to_string()),
                Err(e) => (false, e.clone()),
            };
            self.bwrite_record(ok, detail);
            return;
        }
        if self.batch.is_some() && was_read {
            self.batch_disk_done(outcome, "read via HFE".to_string());
            return;
        }
        self.ti99_outcome = Some(outcome);
        self.screen = Screen::Ti99Done;
    }

    /// Reading screen: reads are non-destructive, so Esc (or `c`) aborts safely.
    fn on_reading_key(&mut self, code: KeyCode) {
        if matches!(code, KeyCode::Esc | KeyCode::Char('c') | KeyCode::Char('C')) {
            if let Some(job) = self.read_job.as_mut() {
                if !job.cancelled {
                    job.request_cancel();
                    self.notice = Some("Cancelling read…".to_string());
                }
            }
        }
    }

    fn finalize_read(&mut self) {
        // The identify scan reuses the read machinery but wants the disk's
        // geometry, not a catalogued image.
        if self.flow == Flow::Identify {
            self.finalize_identify();
            return;
        }
        let outcome = {
            let job = match self.read_job.as_ref() {
                Some(job) => job,
                None => return,
            };
            if job.cancelled {
                // Drop the partial capture; a cancelled read isn't a device error.
                let _ = std::fs::remove_file(&job.out_path);
                Err("Read cancelled.".to_string())
            } else if job.succeeded() {
                let size = std::fs::metadata(&job.out_path)
                    .map(|m| m.len() as i64)
                    .unwrap_or(0);
                // A raw-flux capture (.scp/.raw/.hfe) is a flux master, not a
                // decoded sector image — catalogue it as such so browsing decodes
                // it and it re-encodes on edit.
                let ext = job
                    .out_path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("");
                let kind = if formats::is_flux_suffix(ext) {
                    MediaKind::Flux
                } else {
                    MediaKind::Image
                };
                let item = NewMediaItem {
                    kind,
                    path: job.out_path.to_string_lossy().into_owned(),
                    format: Some(job.format.clone()),
                    system: Some(formats::system_for_format(&job.format).to_string()),
                    size_bytes: size,
                    sha256: gwm_core::util::sha256_file(&job.out_path).ok(),
                    source: Source::Device,
                    remote_id: None,
                    tags: self.batch_tags(),
                    notes: self.batch_note(
                        job.summary
                            .map(|(found, total, pct)| format!("{found}/{total} sectors ({pct}%)")),
                    ),
                    fs_format: None,
                    fs_driver: None,
                };
                match self.core.catalog.insert(&item) {
                    Ok(_) => Ok(file_name(&job.out_path)),
                    Err(err) => Err(format!("read succeeded but cataloging failed: {err}")),
                }
            } else {
                let _ = std::fs::remove_file(&job.out_path);
                Err(job
                    .failed
                    .clone()
                    .unwrap_or_else(|| "read did not complete".to_string()))
            }
        };

        if outcome.is_ok() {
            let _ = self.reload_library();
        }
        if self.batch.is_some() {
            let summary = self.read_job.as_ref().and_then(|j| j.summary);
            let mut detail = summary
                .map(|(found, total, pct)| format!("{found}/{total} sectors ({pct}%)"))
                .unwrap_or_default();
            // Every disk of the set gets its track map, saved beside it.
            if outcome.is_ok() && self.save_disk_map().is_ok() {
                detail.push_str(" · track map saved");
            }
            self.batch_disk_done(outcome, detail);
            return;
        }
        self.read_outcome = Some(outcome);
        self.screen = Screen::ReadDone;
    }

    // --- disk media test -------------------------------------------------

    fn enter_disk_test(&mut self) {
        if !self.gw_ready() {
            return;
        }
        self.repair_mode = false;
        self.flow = Flow::DiskTest;
        self.screen = Screen::TestMedia;
    }

    /// "Repair / condition a disk": the same media pick and confirmation, then
    /// straight into the repair loop over every track — no test first.
    fn enter_disk_repair(&mut self) {
        if !self.gw_ready() {
            return;
        }
        self.repair_mode = true;
        self.flow = Flow::DiskTest;
        self.screen = Screen::TestMedia;
    }

    fn on_test_media_key(&mut self, code: KeyCode) {
        let rows = gwm_core::disk_test::MEDIA.len() + 1; // + "Other format…"
        match code {
            KeyCode::Esc | KeyCode::Char('q') => self.screen = Screen::Menu,
            KeyCode::Up | KeyCode::Char('k') => {
                self.test_media_index = self.test_media_index.checked_sub(1).unwrap_or(rows - 1);
            }
            KeyCode::Down | KeyCode::Char('j') => self.test_media_index = (self.test_media_index + 1) % rows,
            KeyCode::Enter => match gwm_core::disk_test::MEDIA.get(self.test_media_index) {
                Some(media) => {
                    self.test_media_label = media.label.to_string();
                    self.chosen_format = media.format.to_string();
                    self.choose_test_format();
                }
                // Any other gw format (a system's own layout, or a custom one).
                None => {
                    if self.formats.is_empty() {
                        self.formats = formats::list_formats();
                    }
                    self.flow = Flow::DiskTest;
                    self.format_filter.clear();
                    self.format_state.select(Some(0));
                    self.notice = Some("Pick the format to test the disk with.".to_string());
                    self.screen = Screen::FormatPicker;
                }
            },
            _ => {}
        }
    }

    /// The chosen format must be one the test can build a reference image for.
    fn choose_test_format(&mut self) {
        match gwm_core::disk_test::geometry(&self.chosen_format) {
            Some(geom) => {
                self.test_geom = Some(geom);
                self.flow = Flow::DiskTest;
                self.drive_index = self.default_drive_index();
                self.screen = Screen::DrivePicker;
            }
            None => {
                self.notice = Some(format!(
                    "{} can't be media-tested — only IBM-style (FM/MFM) sector formats can. Pick one of the media types.",
                    self.chosen_format
                ));
                self.screen = Screen::TestMedia;
            }
        }
    }

    fn on_test_confirm_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Left | KeyCode::Char('-') if self.repair_mode => {
                self.condition_rounds = self.condition_rounds.saturating_sub(1).max(1)
            }
            KeyCode::Right | KeyCode::Char('+') if self.repair_mode => {
                self.condition_rounds = (self.condition_rounds + 1).min(50)
            }
            KeyCode::Char('e') if self.repair_mode => self.condition_erase = !self.condition_erase,
            KeyCode::Char('y') | KeyCode::Char('Y') if self.repair_mode => self.start_repair(),
            KeyCode::Char('y') | KeyCode::Char('Y') => self.start_disk_test(),
            KeyCode::Esc | KeyCode::Char('n') => self.screen = Screen::DrivePicker,
            _ => {}
        }
    }

    fn start_disk_test(&mut self) {
        let Some(geom) = self.test_geom else {
            self.screen = Screen::TestMedia;
            return;
        };
        let _ = gwm_core::device::apply_delays(&self.core.settings.tuning);
        let tracks = gwm_core::device::read_tracks_arg(&self.chosen_format, None, None, false);
        self.test_job = Some(DiskTestJob::start(
            self.chosen_format.clone(),
            self.chosen_drive.clone(),
            geom,
            is_hard_sectored(&self.chosen_format),
            tracks,
        ));
        self.screen = Screen::Testing;
    }

    /// The media test ended: show its result.
    fn test_finished(&mut self) {
        self.screen = Screen::TestDone;
    }

    /// "Repair a disk": write → verify → flip-bits over every track, straight
    /// from the menu (the erase was confirmed on the previous screen).
    fn start_repair(&mut self) {
        let Some(geom) = self.test_geom else {
            self.screen = Screen::TestMedia;
            return;
        };
        let _ = gwm_core::device::apply_delays(&self.core.settings.tuning);
        self.condition_job = Some(ConditionJob::start(
            self.chosen_format.clone(),
            self.chosen_drive.clone(),
            geom,
            gwm_core::disk_test::all_tracks(&geom),
            true,
            self.condition_rounds,
            self.condition_erase,
            is_hard_sectored(&self.chosen_format),
        ));
        self.screen = Screen::Conditioning;
    }

    fn on_testing_key(&mut self, code: KeyCode) {
        if matches!(code, KeyCode::Esc | KeyCode::Char('c')) {
            if let Some(job) = self.test_job.as_mut() {
                if !job.cancelled {
                    job.request_cancel();
                    self.notice = Some("Stopping the test…".to_string());
                }
            }
        }
    }

    fn on_test_done_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char('v') | KeyCode::Char('m') => self.open_test_map(),
            // Same disk type and drive, fresh data.
            KeyCode::Char('r') => self.screen = Screen::TestConfirm,
            // Try to bring the flagged tracks back (experimental).
            KeyCode::Char('c') => {
                if self.test_problem_tracks().is_empty() {
                    self.notice = Some("Nothing to condition — no track was flagged.".to_string());
                } else {
                    self.screen = Screen::ConditionConfirm;
                }
            }
            KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q') => {
                self.test_job = None;
                self.screen = Screen::Menu;
            }
            _ => {}
        }
    }

    /// Tracks the last test flagged (bad sectors, or needed re-reads).
    pub fn test_problem_tracks(&self) -> std::collections::BTreeSet<(u32, u32)> {
        self.test_job
            .as_ref()
            .map(|j| gwm_core::disk_test::problem_tracks(&j.passes))
            .unwrap_or_default()
    }

    fn on_condition_confirm_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Left | KeyCode::Char('-') => self.condition_rounds = self.condition_rounds.saturating_sub(1).max(1),
            KeyCode::Right | KeyCode::Char('+') => self.condition_rounds = (self.condition_rounds + 1).min(50),
            KeyCode::Char('e') => self.condition_erase = !self.condition_erase,
            KeyCode::Char('y') | KeyCode::Char('Y') => self.start_conditioning(),
            KeyCode::Esc | KeyCode::Char('n') => self.screen = Screen::TestDone,
            _ => {}
        }
    }

    fn start_conditioning(&mut self) {
        let tracks = self.test_problem_tracks();
        let Some(job) = self.test_job.as_ref() else { return };
        if tracks.is_empty() {
            self.screen = Screen::TestDone;
            return;
        }
        let _ = gwm_core::device::apply_delays(&self.core.settings.tuning);
        self.condition_job = Some(ConditionJob::start(
            job.format.clone(),
            job.drive.clone(),
            job.geom,
            tracks,
            false,
            self.condition_rounds,
            self.condition_erase,
            is_hard_sectored(&job.format),
        ));
        self.screen = Screen::Conditioning;
    }

    fn on_conditioning_key(&mut self, code: KeyCode) {
        if matches!(code, KeyCode::Esc | KeyCode::Char('c')) {
            if let Some(job) = self.condition_job.as_mut() {
                if !job.cancelled {
                    job.request_cancel();
                    self.notice = Some("Stopping after gw exits…".to_string());
                }
            }
        }
    }

    fn on_condition_done_key(&mut self, code: KeyCode) {
        match code {
            // Conditioning only touched the flagged tracks: prove the whole disk.
            KeyCode::Enter | KeyCode::Char('r') => {
                self.condition_job = None;
                self.repair_mode = false; // the re-test checks; it doesn't repair again
                self.screen = Screen::TestConfirm;
            }
            KeyCode::Esc | KeyCode::Char('q') => {
                self.condition_job = None;
                self.test_job = None;
                self.screen = Screen::Menu;
            }
            _ => {}
        }
    }

    /// The circular sector map of the test (worst pass per track), in the
    /// host's image viewer. Written to the temp folder: a test keeps no image.
    fn open_test_map(&mut self) {
        let Some(job) = self.test_job.as_ref() else { return };
        let tracks = gwm_core::disk_test::track_health(&job.geom, &job.passes);
        let map = gwm_core::diskmap::DiskMap::from_tracks(format!("Media test · {}", job.format), tracks);
        let path = std::env::temp_dir().join("lubeshop-media-test.readmap.bmp");
        match std::fs::write(&path, gwm_core::diskmap::render_bmp(&map)) {
            Ok(()) => {
                self.notice = Some(match open_in_viewer(&path) {
                    Ok(()) => "Sector map opened in your image viewer.".to_string(),
                    Err(err) => format!("Wrote {} but couldn't open a viewer: {err}", path.display()),
                })
            }
            Err(err) => self.notice = Some(format!("Could not write the sector map: {err}")),
        }
    }

    // --- batch write -----------------------------------------------------

    fn enter_batch_write(&mut self) {
        if !self.gw_ready() {
            return;
        }
        self.bwrite = None;
        self.move_purpose = MovePurpose::BatchWriteFolder;
        self.move_item = None;
        let root = self.core.paths.library_dir.clone();
        let here = self.lib_base();
        match here.parent().filter(|p| p.starts_with(&root) && here != root) {
            Some(parent) => self.load_move_level(parent.to_path_buf(), Some(&here)),
            None => self.load_move_level(root, None),
        }
        self.screen = Screen::LibraryMove;
    }

    /// The images in `dir` a batch write can use, in natural order, each with
    /// the plan a single write would pick by default. Sidecars (listings,
    /// sector maps) and KryoFlux `.raw` streams (one file per track) are left out.
    pub fn bwrite_candidates(&self, dir: &Path) -> Vec<BatchWriteFile> {
        let suffixes = formats::image_suffixes();
        let Ok(read) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut files: Vec<PathBuf> = read
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file())
            .filter(|p| {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_lowercase();
                let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
                !name.ends_with(".readmap.bmp")
                    && ext != "raw"
                    && ext != "txt"
                    && suffixes.iter().any(|s| s.eq_ignore_ascii_case(&ext))
            })
            .collect();
        files.sort_by(|a, b| natural_cmp(&file_name(a), &file_name(b)));
        files
            .into_iter()
            .map(|path| {
                let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
                // The catalog entry: same path, or the same file reached another
                // way (the store is often behind a symlink).
                let item = self.library.iter().find(|it| Path::new(&it.path) == path).or_else(|| {
                    let real = std::fs::canonicalize(&path).ok()?;
                    self.library.iter().find(|it| {
                        Path::new(&it.path).file_name() == path.file_name()
                            && std::fs::canonicalize(&it.path).ok().as_ref() == Some(&real)
                    })
                });
                let flux = formats::is_flux_suffix(&ext) || item.is_some_and(|it| matches!(it.kind, MediaKind::Flux));
                let plan = if flux {
                    WritePlan::Flux
                } else if formats::is_sector_container(&ext) {
                    WritePlan::Container
                } else {
                    match item.and_then(|it| it.format.clone()).filter(|f| !f.trim().is_empty()) {
                        Some(f) => WritePlan::Format(f),
                        None => WritePlan::NeedsFormat,
                    }
                };
                BatchWriteFile { path, plan, chosen: true }
            })
            .collect()
    }

    fn bwrite_folder_chosen(&mut self, dir: PathBuf) {
        self.move_purpose = MovePurpose::MoveFile;
        self.bwrite_files = self.bwrite_candidates(&dir);
        if self.bwrite_files.is_empty() {
            self.notice = Some("No disk images in that folder — pick another.".to_string());
            self.move_purpose = MovePurpose::BatchWriteFolder;
            return;
        }
        self.bwrite_dir = dir;
        self.bwrite_index = 0;
        self.bwrite_state.select(Some(0));
        self.screen = Screen::BatchWriteSelect;
    }

    /// The ticked images, in order.
    pub fn bwrite_chosen(&self) -> Vec<BatchWriteFile> {
        self.bwrite_files.iter().filter(|f| f.chosen).cloned().collect()
    }

    fn on_bwrite_select_key(&mut self, code: KeyCode) {
        let n = self.bwrite_files.len();
        match code {
            KeyCode::Esc => {
                // Back to the folders, at this folder's level.
                self.move_purpose = MovePurpose::BatchWriteFolder;
                let dir = self.bwrite_dir.clone();
                let root = self.core.paths.library_dir.clone();
                match dir.parent().filter(|p| p.starts_with(&root) && dir != root) {
                    Some(parent) => self.load_move_level(parent.to_path_buf(), Some(&dir)),
                    None => self.load_move_level(root, None),
                }
                self.screen = Screen::LibraryMove;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.bwrite_index = self.bwrite_index.checked_sub(1).unwrap_or(n.saturating_sub(1));
            }
            KeyCode::Down | KeyCode::Char('j') => self.bwrite_index = (self.bwrite_index + 1) % n.max(1),
            KeyCode::Char(' ') | KeyCode::Char('x') => {
                if let Some(f) = self.bwrite_files.get_mut(self.bwrite_index) {
                    f.chosen = !f.chosen;
                }
            }
            // All, or none if all are already ticked.
            KeyCode::Char('a') => {
                let all = self.bwrite_files.iter().all(|f| f.chosen);
                for f in &mut self.bwrite_files {
                    f.chosen = !all;
                }
            }
            KeyCode::Enter => self.begin_bwrite(),
            _ => {}
        }
        self.bwrite_state.select(Some(self.bwrite_index));
    }

    /// Start the set: ask a format once if any image needs one, then the drive.
    fn begin_bwrite(&mut self) {
        let files = self.bwrite_chosen();
        if files.is_empty() {
            self.notice = Some("Tick at least one image (Space), or a for all.".to_string());
            return;
        }
        let needs_format = files.iter().any(|f| f.plan == WritePlan::NeedsFormat);
        self.bwrite = Some(BatchWrite {
            dir: self.bwrite_dir.clone(),
            results: vec![None; files.len()],
            files,
            next: 0,
            stopped: false,
            fallback_format: None,
        });
        self.flow = Flow::Write;
        self.write_erase = false;
        if needs_format {
            self.notice = Some("Some images have no known format — pick the one to write them with.".to_string());
            self.open_write_format_picker();
        } else {
            self.drive_index = self.default_drive_index();
            self.screen = Screen::DrivePicker;
        }
    }

    fn on_bwrite_prompt_key(&mut self, code: KeyCode) {
        let Some(b) = self.bwrite.as_mut() else {
            self.screen = Screen::Menu;
            return;
        };
        if b.finished() {
            if matches!(code, KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q')) {
                self.bwrite = None;
                self.screen = Screen::Menu;
            }
            return;
        }
        match code {
            // Write this disk: the prompt is the erase confirmation.
            KeyCode::Char('y') | KeyCode::Char('Y') => self.bwrite_start_disk(),
            KeyCode::Char('e') => self.write_erase = !self.write_erase,
            KeyCode::Char('s') => b.record(false, "skipped".to_string(), true),
            KeyCode::Esc => b.stopped = true,
            _ => {}
        }
    }

    /// Set up the single-write state for the current image and write it.
    fn bwrite_start_disk(&mut self) {
        let Some(b) = self.bwrite.as_ref() else { return };
        let Some(file) = b.files.get(b.next).cloned() else { return };
        let fallback = b.fallback_format.clone();
        self.chosen_source = file.path.clone();
        self.chosen_source_name = file_name(&file.path);
        self.write_diskdefs = None;
        self.write_note = None;
        match file.plan {
            WritePlan::Flux => self.chosen_format = String::new(),
            WritePlan::Container => {
                if !self.stage_container_exact_copy() {
                    // It said why; count this disk as failed and stay on it.
                    let why = self.notice.clone().unwrap_or_else(|| "could not prepare the exact copy".to_string());
                    self.bwrite_record(false, why);
                    return;
                }
            }
            WritePlan::Format(f) => self.chosen_format = f,
            WritePlan::NeedsFormat => match fallback {
                Some(f) => self.chosen_format = f,
                None => {
                    self.bwrite_record(false, "no format chosen for this image".to_string());
                    return;
                }
            },
        }
        self.start_write();
    }

    /// A batch disk's write (and read-back, for raw writes) finished.
    fn bwrite_disk_done(&mut self) {
        let (ok, mut detail) = match &self.write_outcome {
            Some(Ok(_)) => (true, "written".to_string()),
            Some(Err(e)) => (false, e.clone()),
            None => (false, "write did not complete".to_string()),
        };
        let mut ok = ok;
        if let Some((verified, text)) = self.verify_result.take() {
            ok = ok && verified;
            detail = format!("{detail} · {text}");
        } else if ok {
            detail.push_str(" · verified by gw");
        }
        if let Some(n) = self.write_note.take() {
            detail = format!("{detail} · {n}");
        }
        self.write_job = None;
        self.verify_job = None;
        self.bwrite_record(ok, detail);
    }

    fn bwrite_record(&mut self, ok: bool, detail: String) {
        if let Some(b) = self.bwrite.as_mut() {
            b.record(ok, detail, ok);
        }
        self.screen = Screen::BatchWritePrompt;
    }

    // --- batch read ------------------------------------------------------

    fn enter_batch_read(&mut self) {
        if !self.gw_ready() {
            return;
        }
        self.open_batch_setup();
    }

    #[cfg(test)]
    fn enter_batch_read_for_test(&mut self) {
        self.open_batch_setup();
    }

    fn open_batch_setup(&mut self) {
        self.batch = None;
        if self.batch_dir.as_os_str().is_empty() || !self.batch_dir.is_dir() {
            self.batch_dir = self.lib_base();
        }
        self.batch_row = 0;
        self.batch_count_typing = false;
        self.screen = Screen::BatchSetup;
    }

    /// Rows on the batch form: name, disks, folder, start.
    pub const BATCH_ROWS: usize = 4;

    fn on_batch_setup_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        let row = self.batch_row;
        let typing_count = std::mem::take(&mut self.batch_count_typing);
        match code {
            KeyCode::Esc => self.screen = Screen::Menu,
            KeyCode::Up | KeyCode::BackTab => {
                self.batch_row = row.checked_sub(1).unwrap_or(Self::BATCH_ROWS - 1);
            }
            KeyCode::Down | KeyCode::Tab => self.batch_row = (row + 1) % Self::BATCH_ROWS,
            KeyCode::Enter => match row {
                0 | 1 => self.batch_row = row + 1,
                2 => self.open_batch_folder_picker(),
                _ => self.begin_batch(),
            },
            KeyCode::Left | KeyCode::Char('-') if row == 1 => {
                self.batch_count = self.batch_count.saturating_sub(1).max(1);
            }
            KeyCode::Right | KeyCode::Char('+') if row == 1 => {
                self.batch_count = (self.batch_count + 1).min(99);
            }
            KeyCode::Char(c @ '0'..='9') if row == 1 => {
                let d = c as u32 - '0' as u32;
                let two_digit = self.batch_count * 10 + d;
                self.batch_count = if typing_count && two_digit <= 99 {
                    two_digit
                } else {
                    d.max(1)
                };
                self.batch_count_typing = true;
            }
            _ if row == 0 => edit_input(&mut self.batch_name_input, code, mods),
            _ => {}
        }
    }

    /// The set's name as typed, made safe for a file name.
    pub fn batch_name(&self) -> String {
        self.batch_name_input.text().trim().replace(['/', '\\'], "_")
    }

    fn open_batch_folder_picker(&mut self) {
        self.move_purpose = MovePurpose::BatchFolder;
        self.move_item = None;
        let root = self.core.paths.library_dir.clone();
        let current = self.batch_dir.clone();
        // Open at the chosen folder's level, with it highlighted.
        match current.parent().filter(|p| p.starts_with(&root) && current != root) {
            Some(parent) => self.load_move_level(parent.to_path_buf(), Some(&current)),
            None => self.load_move_level(root, None),
        }
        self.screen = Screen::LibraryMove;
    }

    /// The batch's folder was picked (or just made): back to the form, on Start.
    fn batch_folder_chosen(&mut self, dir: PathBuf) {
        self.batch_dir = dir;
        self.move_purpose = MovePurpose::MoveFile;
        self.batch_row = Self::BATCH_ROWS - 1;
        self.screen = Screen::BatchSetup;
    }

    /// Start the set: remember it, then the usual format → drive → options,
    /// chosen once for every disk.
    fn begin_batch(&mut self) {
        let name = self.batch_name();
        if name.is_empty() {
            self.notice = Some("Give the disk set a name first — the disks are saved as <name>-disk1, -disk2, …".to_string());
            self.batch_row = 0;
            return;
        }
        if self.formats.is_empty() {
            self.formats = formats::list_formats();
        }
        if self.formats.is_empty() {
            self.notice = Some("Could not read the format list from gw.".to_string());
            return;
        }
        self.batch = Some(BatchRead {
            name,
            count: self.batch_count,
            dir: self.batch_dir.clone(),
            next: 1,
            results: Vec::new(),
            stopped: false,
        });
        self.flow = Flow::Read;
        self.format_filter.clear();
        self.format_state.select(Some(0));
        self.notice = Some(format!(
            "Pick the format of the disks — it's used for all {}.",
            self.batch_count
        ));
        self.screen = Screen::FormatPicker;
    }

    fn on_batch_prompt_key(&mut self, code: KeyCode) {
        let Some(batch) = self.batch.as_mut() else {
            self.screen = Screen::Menu;
            return;
        };
        if batch.finished() {
            match code {
                // Open the set's folder in the Library.
                KeyCode::Enter => {
                    let dir = batch.dir.clone();
                    self.batch = None;
                    self.lib_subpath = dir
                        .strip_prefix(&self.core.paths.library_dir)
                        .map(Path::to_path_buf)
                        .unwrap_or_default();
                    self.lib_state.select(Some(0));
                    self.enter_library();
                }
                KeyCode::Esc | KeyCode::Char('q') => {
                    self.batch = None;
                    self.screen = Screen::Menu;
                }
                _ => {}
            }
            return;
        }
        match code {
            KeyCode::Enter => self.start_read(),
            // Skip this disk (missing, or unreadable after a few tries).
            KeyCode::Char('s') => {
                let disk = batch.next;
                batch.record(
                    BatchDisk { disk, ok: false, file: None, detail: "skipped".to_string() },
                    true,
                );
            }
            // End the set early; what's been read stays.
            KeyCode::Esc => batch.stopped = true,
            _ => {}
        }
    }

    /// A batch disk's read finished: note it and wait for the next disk.
    fn batch_disk_done(&mut self, outcome: Result<String, String>, detail: String) {
        let Some(batch) = self.batch.as_mut() else {
            return;
        };
        let disk = batch.next;
        match outcome {
            Ok(file) => batch.record(BatchDisk { disk, ok: true, file: Some(file), detail }, true),
            Err(reason) => batch.record(BatchDisk { disk, ok: false, file: None, detail: reason }, false),
        }
        self.screen = Screen::BatchPrompt;
    }

    /// Catalog tags for a read: a batch disk is tagged with its set's name.
    fn batch_tags(&self) -> Vec<String> {
        self.batch.as_ref().map(|b| vec![b.name.clone()]).unwrap_or_default()
    }

    /// Catalog note for a read: a batch disk's says which disk of the set it is.
    fn batch_note(&self, note: Option<String>) -> Option<String> {
        match (&self.batch, note) {
            (Some(b), Some(n)) => Some(format!("Disk {} of {} · {n}", b.next, b.count)),
            (Some(b), None) => Some(format!("Disk {} of {}", b.next, b.count)),
            (None, n) => n,
        }
    }

    // --- write lifecycle -------------------------------------------------

    fn start_write(&mut self) {
        // TI-99: convert the .dsk to HFE, then gw-write the bitstream.
        if self.chosen_format == formats::TI99 {
            self.ti99_job = Some(Ti99Job::start(
                true,
                self.chosen_drive.clone(),
                self.chosen_source.clone(),
                self.chosen_source_name.clone(),
                None,
                self.write_erase,
            ));
            self.ti99_outcome = None;
            self.screen = Screen::Ti99Transfer;
            return;
        }
        let in_path = self.chosen_source.to_string_lossy().into_owned();
        self.write_job = Some(WriteJob::start(
            self.chosen_format.clone(),
            self.chosen_drive.clone(),
            self.write_erase,
            in_path,
            self.chosen_source_name.clone(),
            self.write_diskdefs.clone(),
        ));
        self.write_outcome = None;
        self.screen = Screen::Writing;
    }

    fn finalize_write(&mut self) {
        let outcome = {
            let job = match self.write_job.as_ref() {
                Some(job) => job,
                None => return,
            };
            if job.succeeded() {
                Ok(job.source.clone())
            } else {
                Err(job
                    .failed
                    .clone()
                    .unwrap_or_else(|| "write did not complete".to_string()))
            }
        };
        let raw = self.chosen_format.is_empty();
        let succeeded = outcome.is_ok();
        self.write_outcome = Some(outcome);
        self.verify_result = None;
        // An exact copy (raw playback) is the one write gw can't verify itself —
        // read it back and compare with what the image holds.
        if raw && succeeded {
            self.verify_job = Some(VerifyJob::start(
                self.chosen_source.clone(),
                self.chosen_drive.clone(),
            ));
            self.screen = Screen::Verifying;
        } else if self.bwrite.is_some() {
            self.bwrite_disk_done();
        } else {
            self.screen = Screen::WriteDone;
        }
    }

    /// The read-back finished (or was skipped): show its verdict with the write.
    fn finalize_verify(&mut self) {
        let Some(job) = self.verify_job.take() else {
            return;
        };
        self.verify_result = Some(if job.cancelled {
            (false, "Read-back skipped".to_string())
        } else {
            match job.outcome {
                Some(Ok(o)) => (o.ok(), o.describe()),
                Some(Err(e)) => (false, e),
                None => (false, "Read-back did not complete".to_string()),
            }
        });
        if self.bwrite.is_some() {
            self.bwrite_disk_done();
            return;
        }
        self.screen = Screen::WriteDone;
    }

    fn on_verifying_key(&mut self, code: KeyCode) {
        if matches!(code, KeyCode::Esc | KeyCode::Char('q')) {
            if let Some(job) = self.verify_job.as_mut() {
                job.request_cancel();
            }
        }
    }

    // --- tools installer -------------------------------------------------

    fn refresh_tool_status(&mut self) {
        self.tool_status = gwm_core::tools::TOOLS
            .iter()
            .map(|t| gwm_core::tools::installed(t.cmd))
            .collect();
        // Probe each tool's version in the background (spawns the tools, so it must
        // not block the render). Fills in `tool_versions` as results arrive.
        self.tool_versions = vec![VersionState::Pending; gwm_core::tools::TOOLS.len()];
        self.version_job = Some(VersionJob::start());
        // Installing the diagnostic fork from this screen is the usual way the
        // answer changes mid-session, so re-probe here rather than leaving the
        // startup result to go stale and the menu to refuse a tool that is now
        // sitting right there.
        self.diag_supported = gwm_core::diag::probe(&diag_command(&self.core));
    }

    fn enter_tools(&mut self) {
        self.refresh_tool_status();
        self.tools_index = 0;
        self.screen = Screen::Tools;
    }

    fn on_tools_key(&mut self, code: KeyCode) {
        let count = gwm_core::tools::TOOLS.len();
        match code {
            KeyCode::Esc | KeyCode::Char('q') => self.screen = Screen::Menu,
            KeyCode::Up | KeyCode::Char('k') => {
                self.tools_index = self.tools_index.checked_sub(1).unwrap_or(count - 1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.tools_index = (self.tools_index + 1) % count;
            }
            KeyCode::Enter => self.activate_tool(),
            _ => {}
        }
    }

    fn activate_tool(&mut self) {
        let tool = gwm_core::tools::TOOLS[self.tools_index];
        if self.tool_status.get(self.tools_index).copied().unwrap_or(false) {
            self.notice = Some(format!("{} is already installed.", tool.label));
            return;
        }
        // Resolve how to install it on *this* system (apt/dnf/zypper/AUR + pipx).
        match gwm_core::tools::install_plan(&tool) {
            gwm_core::tools::InstallPlan::Run(cmd) => {
                // Don't touch the system yet: show a plain-English warning and make
                // the user agree first (see on_tool_confirm_key).
                self.tool_confirm = Some((self.tools_index, cmd));
                self.screen = Screen::ToolConfirm;
            }
            gwm_core::tools::InstallPlan::Manual { note, site } => {
                self.notice = Some(format!("{}: {note} {site}", tool.label));
            }
        }
    }

    fn on_tool_confirm_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => {
                if let Some((idx, cmd)) = self.tool_confirm.take() {
                    // Run interactively — the run loop suspends the TUI so the
                    // package manager can prompt for a password. Remember the tool
                    // so we can tell if it actually landed once the command returns.
                    self.installing_tool = Some(idx);
                    self.run_interactive = Some(cmd);
                }
            }
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Char('q') => {
                self.tool_confirm = None;
                self.screen = Screen::Tools;
                self.notice = Some("Install cancelled — nothing was changed.".to_string());
            }
            _ => {}
        }
    }

    /// Ask about the drive's geometry before cleaning it.
    fn start_clean(&mut self) {
        if !self.core.gw.available {
            self.notice = Some("gw is unavailable — check the footer.".to_string());
            return;
        }
        self.screen = Screen::CleanOptions;
    }

    fn on_clean_options_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Esc | KeyCode::Backspace => self.screen = Screen::Menu,
            KeyCode::Char(' ')
            | KeyCode::Char('x')
            | KeyCode::Left
            | KeyCode::Right
            | KeyCode::Up
            | KeyCode::Down => {
                self.core.settings.clean_48tpi = !self.core.settings.clean_48tpi;
                // A drive's TPI doesn't change between runs, so remember it.
                let _ = self.core.save_settings();
            }
            KeyCode::Enter => self.run_clean(),
            _ => {}
        }
    }

    /// Clean the (default) drive with a zig-zag pattern via `gw clean`.
    fn run_clean(&mut self) {
        let drive = self.core.settings.default_drive.clone();
        let label = format!("Cleaning drive {drive}");
        let cmd = format!(
            "gw clean --drive={drive}{} 2>&1",
            clean_cyls_arg(self.core.settings.clean_48tpi)
        );
        self.install_return = Screen::Menu;
        self.install_job = Some(InstallJob::start(label, cmd));
        self.screen = Screen::Installing;
    }

    fn on_installing_key(&mut self, code: KeyCode) {
        let finished = self.install_job.as_ref().map(|j| j.finished).unwrap_or(true);
        if finished && matches!(code, KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q')) {
            self.install_job = None;
            if self.install_return == Screen::Tools {
                self.refresh_tool_status();
            }
            self.screen = self.install_return;
        }
    }
}

/// Edit an optional cylinder override on the read-options screen. `None` means
/// "format default": Right/typing sets a number, Left counts down to `None`, and
/// Backspace/Del clears back to the default. Capped at 84 (max realistic cyls).
/// Which `gw` runs the live diagnostic.
///
/// `diag` exists only in the diagnostic fork of the Greaseweazle tools, so
/// this is settable separately from the `gw` used for reads and writes: point
/// it at the fork without giving up a known-good `gw` for everything else.
/// Unset means plain `gw`, which is right when the fork *is* what is
/// installed.
fn diag_command(core: &Core) -> String {
    if let Some(cmd) = core.settings.diag_command.as_ref() {
        return cmd.clone();
    }
    // The Tools screen installs the fork as `gw-diag` (pipx --suffix) so it can
    // sit beside a stock `gw`. Prefer it when it's there, so installing from
    // Tools is all the user has to do; otherwise plain `gw`, which is right
    // when the fork is what got installed under that name.
    if gwm_core::tools::installed("gw-diag") {
        "gw-diag".to_string()
    } else {
        "gw".to_string()
    }
}

/// The cylinder-count argument for `gw clean`.
///
/// `gw clean` defaults to 80 cylinders. On a 48 TPI (40-cylinder) drive that
/// walks the head into the stop for half of every pass — noisy at best — so a
/// 48 TPI drive is told its real geometry. An 80-cylinder drive wants gw's own
/// default, hence no flag rather than an explicit 80.
fn clean_cyls_arg(is_48tpi: bool) -> &'static str {
    if is_48tpi {
        " --cyls=40"
    } else {
        ""
    }
}

fn adjust_track(value: &mut Option<u32>, code: KeyCode) {
    match code {
        KeyCode::Right => *value = Some(value.map_or(0, |n| (n + 1).min(84))),
        KeyCode::Left => *value = value.and_then(|n| n.checked_sub(1)),
        KeyCode::Backspace | KeyCode::Delete => *value = None,
        KeyCode::Char(c) if c.is_ascii_digit() => {
            let d = c as u32 - '0' as u32;
            *value = Some((value.unwrap_or(0) * 10 + d).min(84));
        }
        _ => {}
    }
}

fn is_typing(mods: KeyModifiers) -> bool {
    !mods.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER)
}

/// Whether a gw format's media is hard-sectored (so `--hard-sectors` is pre-ticked).
fn is_hard_sectored(format: &str) -> bool {
    ["northstar", "micropolis"]
        .iter()
        .any(|p| format.starts_with(p))
}

/// Apply a key to a text field: printable chars insert at the cursor, and the
/// usual editing/navigation keys move or delete. Enter/Esc are handled by the
/// caller (they mean different things per screen).
fn edit_input(input: &mut TextInput, code: KeyCode, mods: KeyModifiers) {
    match code {
        KeyCode::Backspace => input.backspace(),
        KeyCode::Delete => input.delete(),
        KeyCode::Left => input.left(),
        KeyCode::Right => input.right(),
        KeyCode::Home => input.home(),
        KeyCode::End => input.end(),
        KeyCode::Char(c) if is_typing(mods) => input.insert(c),
        _ => {}
    }
}

fn move_list(state: &mut ListState, len: usize, delta: isize) {
    if len == 0 {
        state.select(None);
        return;
    }
    let current = state.selected().unwrap_or(0) as isize;
    let next = (current + delta).rem_euclid(len as isize) as usize;
    state.select(Some(next));
}

/// Wrap a plain `usize` cursor within `[0, len)`.
fn move_list_index(idx: &mut usize, len: usize, delta: isize) {
    if len == 0 {
        *idx = 0;
        return;
    }
    *idx = ((*idx as isize + delta).rem_euclid(len as isize)) as usize;
}

/// Formats offered by "Send to Gotek", in menu order. HFE first (the safe default).
pub const GOTEK_FORMATS: [GotekFormat; 3] = [
    GotekFormat::Hfe,
    GotekFormat::HfeV3,
    GotekFormat::CopyNative,
];

/// The output filename on the Gotek drive: keep the name for copy-as-is, else swap
/// the extension for `.hfe`.
pub fn gotek_out_name(source_name: &str, format: GotekFormat) -> String {
    match format.extension() {
        Some(ext) => {
            let stem = Path::new(source_name)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(source_name);
            format!("{stem}.{ext}")
        }
        None => source_name.to_string(),
    }
}

fn file_name(path: &PathBuf) -> String {
    path.file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("image")
        .to_string()
}

/// Open `path` in the host's default handler (image viewer / browser). Spawns
/// detached so it never blocks the TUI. Platform-specific launcher.
fn open_in_viewer(path: &Path) -> std::io::Result<()> {
    use std::process::{Command, Stdio};
    #[cfg(target_os = "macos")]
    let mut cmd = Command::new("open");
    #[cfg(target_os = "windows")]
    let mut cmd = {
        // `start` is a cmd builtin; the empty "" is its window-title argument.
        let mut c = Command::new("cmd");
        c.args(["/C", "start", ""]);
        c
    };
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    let mut cmd = Command::new("xdg-open");

    cmd.arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
}

fn item_file_name(item: &MediaItem) -> String {
    Path::new(&item.path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(item.path.as_str())
        .to_string()
}

/// True if `dir` has no entries at all (a freshly created organising folder).
/// Unreadable dirs count as empty so a permissions hiccup never wrongly hides a
/// folder the user just made.
fn dir_is_empty(dir: &Path) -> bool {
    std::fs::read_dir(dir)
        .map(|mut d| d.next().is_none())
        .unwrap_or(true)
}

/// Turn an in-image file name into a safe single host-filename component. TRS-80
/// names are `NAME/EXT`; the `/` maps to `.` (as it does on real TRS-80 hosts),
/// and any stray separator is neutralised so the name can't escape its folder.
fn safe_host_name(name: &str) -> String {
    name.replace('/', ".").replace('\\', "_")
}

/// Whether `name` is a non-representative member of a KryoFlux stream capture and
/// should be hidden from the library view. KryoFlux writes one `.raw` file per
/// track/side, named `<base><TT>.<S>.raw` (zero-padded 2+ digit track, 1-digit
/// side). `hxcfe` loads the whole disk from any one of them, so we keep only the
/// track-0 side-0 file and hide every other track/side. Standalone `.raw`
/// captures (no `<TT>.<S>` suffix) are never hidden.
fn is_hidden_flux_track(name: &str) -> bool {
    let lower = name.to_lowercase();
    let Some(stem) = lower.strip_suffix(".raw") else {
        return false;
    };
    let Some((head, side)) = stem.rsplit_once('.') else {
        return false;
    };
    if side.len() != 1 || !side.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    let mut track_digits: Vec<char> =
        head.chars().rev().take_while(|c| c.is_ascii_digit()).collect();
    // KryoFlux tracks are always zero-padded to ≥2 digits; a single trailing
    // digit is more likely part of the disk's name than a track number.
    if track_digits.len() < 2 {
        return false;
    }
    track_digits.reverse();
    let track: u32 = track_digits.iter().collect::<String>().parse().unwrap_or(0);
    let side: u32 = side.parse().unwrap_or(0);
    track != 0 || side != 0
}

/// A path alongside `base` with its extension replaced by `ext`, made unique by
/// appending ` (2)`, ` (3)`, … if something is already there.
fn unique_sibling(base: &Path, ext: &str) -> PathBuf {
    let candidate = base.with_extension(ext);
    if !candidate.exists() {
        return candidate;
    }
    let dir = base.parent().unwrap_or_else(|| Path::new("."));
    let stem = base.file_stem().and_then(|s| s.to_str()).unwrap_or("image");
    for n in 2..1000 {
        let candidate = dir.join(format!("{stem} ({n}).{ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    base.with_extension(ext)
}

#[cfg(test)]
mod clean_options {
    use super::*;

    /// The 48 TPI tick is the whole point of the screen: it must reach the
    /// command line, and must *not* appear for an 80-track drive (where gw's
    /// own default is what we want).
    #[test]
    fn cyls_flag_only_appears_for_a_48_tpi_drive() {
        assert_eq!(clean_cyls_arg(true), " --cyls=40");
        assert_eq!(clean_cyls_arg(false), "");

        // The shape the command actually takes, both ways round.
        assert_eq!(
            format!("gw clean --drive=a{} 2>&1", clean_cyls_arg(true)),
            "gw clean --drive=a --cyls=40 2>&1"
        );
        assert_eq!(
            format!("gw clean --drive=a{} 2>&1", clean_cyls_arg(false)),
            "gw clean --drive=a 2>&1"
        );
    }

    /// Space toggles the tick, and Enter goes on to run the clean rather than
    /// toggling. Driven through the real key handler.
    #[test]
    fn space_toggles_and_esc_backs_out() {
        let mut app = App::new(crate::app::test_core());
        app.screen = Screen::CleanOptions;
        let before = app.core.settings.clean_48tpi;

        app.test_key(KeyCode::Char(' '), KeyModifiers::NONE);
        assert_eq!(app.core.settings.clean_48tpi, !before);
        app.test_key(KeyCode::Char(' '), KeyModifiers::NONE);
        assert_eq!(app.core.settings.clean_48tpi, before, "not a one-way switch");

        app.test_key(KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(app.screen, Screen::Menu);
    }
}

#[cfg(test)]
mod flux_tracks {
    use super::is_hidden_flux_track;

    #[test]
    fn hides_all_but_track0_side0_of_a_kryoflux_set() {
        // The representative file stays visible.
        assert!(!is_hidden_flux_track("TRS-SPOOK00.0.raw"));
        // Other tracks / the second side are hidden.
        assert!(is_hidden_flux_track("TRS-SPOOK01.0.raw"));
        assert!(is_hidden_flux_track("TRS-SPOOK19.0.raw"));
        assert!(is_hidden_flux_track("TRS-SPOOK00.1.raw"));
        // Standalone captures and non-raw files are never hidden.
        assert!(!is_hidden_flux_track("disk.raw"));
        assert!(!is_hidden_flux_track("capture.0.raw"));
        assert!(!is_hidden_flux_track("game2.0.raw"));
        assert!(!is_hidden_flux_track("Burntime-Disk4.adf"));
    }
}

#[cfg(test)]
mod format_labels {
    use super::*;

    #[test]
    fn label_editor_prefills_and_cancels_without_saving() {
        let mut app = App::new(crate::app::test_core());
        app.formats = vec!["ibm.1440".to_string()];
        // Decode flow so the read/write-only TI-99 entry isn't injected here.
        app.flow = Flow::Decode;
        app.screen = Screen::FormatPicker;
        app.reset_format_selection();

        // Effective label falls back to the generated description.
        assert_eq!(app.format_label("ibm.1440"), gwm_core::formats::describe_format("ibm.1440"));

        // Ctrl+E opens the editor pre-filled with that label.
        app.test_key(KeyCode::Char('e'), KeyModifiers::CONTROL);
        let (fmt, input) = app.format_editing.as_ref().expect("editor should be open");
        assert_eq!(fmt, "ibm.1440");
        assert_eq!(input.text(), gwm_core::formats::describe_format("ibm.1440"));

        // Typing edits the buffer; Esc cancels without persisting an override.
        app.test_key(KeyCode::Char('!'), KeyModifiers::NONE);
        app.test_key(KeyCode::Esc, KeyModifiers::NONE);
        assert!(app.format_editing.is_none());
        assert!(!app.core.settings.format_labels.contains_key("ibm.1440"));
    }
}

#[cfg(test)]
mod archive_live {
    //! On-demand checks against the live archive.org API (network-gated, so
    //! `#[ignore]`d): `cargo test -p gwm-tui -- --ignored archive`.
    use super::*;

    /// Pump the in-flight [`NetJob`] to completion (up to ~30s) and route it.
    fn pump_net(app: &mut App) {
        for _ in 0..300 {
            if app.net_job.as_mut().map(NetJob::pump).unwrap_or(false) {
                app.finalize_net_fetch();
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("archive.org fetch timed out");
    }

    #[test]
    #[ignore = "hits the live archive.org API"]
    fn live_search_then_files_flow() {
        let mut app = App::new(crate::app::test_core());

        // Type a query and search, through the real key handlers + worker thread.
        app.screen = Screen::ArchiveSearch;
        for c in "amiga workbench".chars() {
            app.test_key(KeyCode::Char(c), KeyModifiers::NONE);
        }
        app.test_key(KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(app.screen, Screen::ArchiveFetching);
        pump_net(&mut app);
        assert_eq!(app.screen, Screen::ArchiveResults);
        assert!(!app.archive_hits.is_empty(), "search returned no hits");

        // Open a deterministic item known to hold .adz images, and list its files.
        app.archive_hits = vec![SearchHit {
            identifier: "commodore-amiga-floppy-disk-images".into(),
            title: "Commodore Amiga Floppy Disk Images".into(),
            downloads: 0,
            mediatype: "software".into(),
        }];
        app.archive_hits_state.select(Some(0));
        app.test_key(KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(app.screen, Screen::ArchiveFetching);
        pump_net(&mut app);
        assert_eq!(app.screen, Screen::ArchiveFiles);
        assert!(!app.archive_files.is_empty(), "no importable image files found");
        assert!(app.archive_files.iter().any(|f| f.is_gzipped()));
    }
}

#[cfg(test)]
mod menu_keys {
    use super::{menu_key_pos, App, KeyCode, KeyModifiers, Screen, MENU_ITEMS, MENU_KEYS};

    /// Arrows and Tab walk the columns; rows wrap within a column and are
    /// kept (or clamped) when changing column.
    #[test]
    fn arrows_and_tab_move_between_and_within_columns() {
        let mut app = App::new(crate::app::test_core());
        app.screen = Screen::Menu;
        app.menu_index = 0;
        let key = |app: &mut App, k| app.test_key(k, KeyModifiers::NONE);
        key(&mut app, KeyCode::Down);
        assert_eq!(app.menu_index, 1, "Batch read");
        key(&mut app, KeyCode::Tab);
        assert_eq!(app.menu_index, 16, "row 1 of Diagnostic / Repair: Repair / condition a disk");
        key(&mut app, KeyCode::Right);
        assert_eq!(app.menu_index, 13, "row 1 of Settings: Tools");
        key(&mut app, KeyCode::Right);
        assert_eq!(app.menu_index, 1, "wraps back to I/O");
        key(&mut app, KeyCode::BackTab);
        assert_eq!(app.menu_index, 13, "Shift+Tab goes the other way");
        // A long column's low row clamps into a shorter one.
        app.menu_index = 12; // Import from archive.org, row 6
        key(&mut app, KeyCode::Right);
        assert_eq!(app.menu_index, 6, "last row of Diagnostic / Repair: Reset the device");
        key(&mut app, KeyCode::Down);
        assert_eq!(app.menu_index, 3, "wraps to the top of the column");
        key(&mut app, KeyCode::Up);
        assert_eq!(app.menu_index, 6);
        key(&mut app, KeyCode::Left);
        assert_eq!(app.menu_index, 10, "row 5 of I/O: Library");
    }

    #[test]
    fn every_item_is_in_exactly_one_column() {
        let mut all: Vec<usize> = super::MENU_COLUMNS.iter().flat_map(|(_, items)| items.iter().copied()).collect();
        all.sort_unstable();
        assert_eq!(all, (0..MENU_ITEMS.len()).collect::<Vec<_>>());
        assert_eq!(super::menu_position(0), (0, 0));
        assert_eq!(super::menu_position(3), (1, 0), "Test disk media heads Diagnostic / Repair");
        assert_eq!(super::menu_position(15), (2, 3), "Quit is last in Settings");
    }

    #[test]
    fn every_menu_item_has_a_unique_letter_that_is_in_its_label() {
        let mut seen = std::collections::HashSet::new();
        for (label, key) in MENU_ITEMS.iter().zip(MENU_KEYS.iter()) {
            assert!(seen.insert(*key), "accelerator {key:?} used twice");
            assert!(menu_key_pos(label, *key).is_some(), "{key:?} is not in {label:?}");
            assert!(!matches!(key, 'u' | 'j' | 'k'), "{key:?} is reserved");
        }
        // The letters land where a reader expects them.
        assert_eq!(menu_key_pos("Test drive RPM", 'p'), Some(12));
        assert_eq!(menu_key_pos("Reset the device", 'e'), Some(1));
        assert_eq!(menu_key_pos("Clean drive", 'v'), Some(9));
        assert_eq!(menu_key_pos("Import from archive.org", 'a'), Some(12));
    }
}

#[cfg(test)]
mod move_picker {
    use super::*;
    use gwm_core::models::{MediaItem, MediaKind, Source};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn item(id: i64, path: &Path) -> MediaItem {
        MediaItem {
            id,
            kind: MediaKind::Image,
            path: path.to_string_lossy().into_owned(),
            format: None,
            system: None,
            size_bytes: 0,
            sha256: None,
            source: Source::Import,
            remote_id: None,
            tags: Vec::new(),
            notes: None,
            fs_format: None,
            fs_driver: None,
            created_at: chrono::Utc::now(),
        }
    }

    fn screen_text(app: &mut App) -> String {
        let mut t = Terminal::new(TestBackend::new(100, 30)).unwrap();
        t.draw(|f| crate::ui::render(app, f)).unwrap();
        let buf = t.backend().buffer().clone();
        (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The picker shows one level at a time: top-level folders first, `›` on
    /// the ones with sub-folders, → to open, ← back up to the folder you left,
    /// and the highlighted destination's full path in the header. Junk, hidden
    /// and `originals/` folders stay out, as in the library view.
    #[test]
    fn walks_folders_one_level_at_a_time() {
        let root = std::env::temp_dir().join(format!("gwm-move-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for d in ["Games/Arcade", "Games/Empty", "Utils", ".hidden", "junk", "originals"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        std::fs::write(root.join("junk/readme"), "not an image").unwrap();
        std::fs::write(root.join("Games/Arcade/pac.img"), "x").unwrap();
        std::fs::write(root.join("top.img"), "x").unwrap();

        let mut app = App::new(crate::app::test_core());
        app.core.paths.library_dir = root.clone();
        app.library = vec![item(1, &root.join("top.img")), item(2, &root.join("Games/Arcade/pac.img"))];
        app.move_item = Some((1, root.join("top.img").to_string_lossy().into_owned(), "top.img".into()));
        app.load_move_level(root.clone(), None);
        app.screen = Screen::LibraryMove;

        let games = root.join("Games");
        assert_eq!(app.move_targets, vec![root.clone(), games.clone(), root.join("Utils")]);
        assert_eq!(app.move_has_children, vec![false, true, false]);
        assert_eq!(app.move_state.selected(), Some(1), "starts on the first folder");

        let text = screen_text(&mut app);
        assert!(text.contains("Move “top.img” to:"), "{text}");
        assert!(text.contains("⌂ store / Games"), "{text}");
        assert!(text.contains("Games  ›"), "{text}");
        assert!(text.contains("store root (top level)  (it's here now)"), "{text}");
        assert!(!text.contains("Arcade"), "sub-folders stay hidden until opened");

        // → opens Games; the header follows the highlight.
        app.test_key(KeyCode::Right, KeyModifiers::NONE);
        assert_eq!(app.move_dir, games);
        assert_eq!(app.move_targets, vec![games.clone(), games.join("Arcade"), games.join("Empty")]);
        let text = screen_text(&mut app);
        assert!(text.contains("⌂ store / Games / Arcade"), "{text}");
        assert!(text.contains("this folder"), "{text}");

        // The "this folder" row targets the level itself.
        app.test_key(KeyCode::Up, KeyModifiers::NONE);
        assert_eq!(app.move_state.selected(), Some(0));
        let text = screen_text(&mut app);
        let header = text.lines().find(|l| l.contains("⌂ store")).unwrap_or_default();
        assert_eq!(header.trim(), "⌂ store / Games", "{text}");

        // ← goes back up and lands on the folder we came out of.
        app.test_key(KeyCode::Left, KeyModifiers::NONE);
        assert_eq!(app.move_dir, root);
        assert_eq!(app.move_state.selected(), Some(1));

        // → opens even a folder with nothing below (to make one inside it);
        // ← comes back, and ← at the top does nothing.
        app.test_key(KeyCode::Down, KeyModifiers::NONE);
        app.test_key(KeyCode::Right, KeyModifiers::NONE);
        assert_eq!(app.move_dir, root.join("Utils"));
        assert_eq!(app.move_targets, vec![root.join("Utils")]);
        app.test_key(KeyCode::Left, KeyModifiers::NONE);
        assert_eq!(app.move_dir, root);
        assert_eq!(app.move_state.selected(), Some(2));
        app.test_key(KeyCode::Left, KeyModifiers::NONE);
        assert_eq!(app.move_dir, root);

        // The last row is "new folder…", and its header says where it will go.
        app.test_key(KeyCode::Down, KeyModifiers::NONE);
        assert!(screen_text(&mut app).contains("⌂ store / + new folder…"));

        app.test_key(KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(app.screen, Screen::Library);
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod batch_read {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn screen_text(app: &mut App) -> String {
        let mut t = Terminal::new(TestBackend::new(110, 32)).unwrap();
        t.draw(|f| crate::ui::render(app, f)).unwrap();
        let buf = t.backend().buffer().clone();
        (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn keys(app: &mut App, text: &str) {
        for c in text.chars() {
            app.test_key(KeyCode::Char(c), KeyModifiers::NONE);
        }
    }

    #[test]
    fn file_names_count_up_and_never_overwrite() {
        let dir = std::env::temp_dir().join(format!("gwm-batch-names-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(batch_file_path(&dir, "Lotus 1-2-3", 2, "img"), dir.join("Lotus 1-2-3-disk2.img"));
        std::fs::write(dir.join("Lotus 1-2-3-disk2.img"), "x").unwrap();
        assert_eq!(batch_file_path(&dir, "Lotus 1-2-3", 2, "img"), dir.join("Lotus 1-2-3-disk2 (2).img"));
        assert_eq!(batch_file_path(&dir, "a/b", 1, "scp"), dir.join("a_b-disk1.scp"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The whole set-up → prompt → summary path, driven through the real key
    /// handler. Reads are fed in as outcomes (no drive needed).
    #[test]
    fn set_up_pick_folder_then_read_skip_and_retry_disks() {
        let root = std::env::temp_dir().join(format!("gwm-batch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("PC")).unwrap();

        let mut app = App::new(crate::app::test_core());
        app.core.paths.library_dir = root.clone();
        app.library.clear();
        app.lib_subpath = PathBuf::new();
        app.formats = vec!["ibm.360".to_string()];
        app.batch_dir = PathBuf::new();
        app.screen = Screen::Menu;
        app.enter_batch_read_for_test();
        assert_eq!(app.screen, Screen::BatchSetup);
        assert_eq!(app.batch_dir, root);

        // Name, then a two-digit count typed as digits, then back to 4.
        keys(&mut app, "Lotus 1-2-3");
        app.test_key(KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(app.batch_row, 1);
        keys(&mut app, "12");
        assert_eq!(app.batch_count, 12);
        keys(&mut app, "4");
        assert_eq!(app.batch_count, 4, "a third digit starts over");
        app.test_key(KeyCode::Left, KeyModifiers::NONE);
        app.test_key(KeyCode::Right, KeyModifiers::NONE);
        assert_eq!(app.batch_count, 4);

        let text = screen_text(&mut app);
        assert!(text.contains("Saved as Lotus 1-2-3-disk1 … Lotus 1-2-3-disk4"), "{text}");

        // Folder row → the level-by-level picker, in batch mode.
        app.test_key(KeyCode::Enter, KeyModifiers::NONE);
        app.test_key(KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(app.screen, Screen::LibraryMove);
        assert!(screen_text(&mut app).contains("Save the disk set in:"));
        // The picker starts on the first folder (PC): choose it. Then make a
        // new folder inside it, which is pre-named after the set.
        assert_eq!(app.move_state.selected(), Some(1));
        app.test_key(KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(app.screen, Screen::BatchSetup, "picking a folder returns to the form");
        assert_eq!(app.batch_dir, root.join("PC"));
        app.batch_row = 2;
        app.test_key(KeyCode::Enter, KeyModifiers::NONE);
        // Reopened at PC's level with PC highlighted; → steps inside it.
        assert_eq!(app.move_dir, root);
        app.test_key(KeyCode::Right, KeyModifiers::NONE);
        assert_eq!(app.move_dir, root.join("PC"));
        let new_row = app.move_targets.len();
        app.move_state.select(Some(new_row));
        app.test_key(KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(app.screen, Screen::NewFolder);
        assert_eq!(app.folder_input.text(), "Lotus 1-2-3");
        app.test_key(KeyCode::Enter, KeyModifiers::NONE);
        let set_dir = root.join("PC").join("Lotus 1-2-3");
        assert!(set_dir.is_dir());
        assert_eq!(app.batch_dir, set_dir);
        assert_eq!((app.screen, app.batch_row), (Screen::BatchSetup, 3));

        // Start → the format picker for the whole set; Esc comes back to the form.
        app.test_key(KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(app.screen, Screen::FormatPicker);
        assert!(app.batch.is_some());
        app.test_key(KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(app.screen, Screen::BatchSetup);
        assert!(app.batch.is_none());
        app.test_key(KeyCode::Enter, KeyModifiers::NONE);

        // (Format and drive pickers are the ordinary Read flow.)
        app.chosen_format = "ibm.360".to_string();
        app.chosen_drive = "a".to_string();
        app.read_raw_flux = false;
        app.screen = Screen::ReadOptions;
        app.test_key(KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(app.screen, Screen::BatchPrompt);
        assert_eq!(app.read_out_path(), set_dir.join("Lotus 1-2-3-disk1.img"));
        let text = screen_text(&mut app);
        assert!(text.contains("Put disk 1 of 4 in drive A and press Enter."), "{text}");

        // Disk 1 reads; its catalog note says which disk it is.
        assert_eq!(app.batch_note(Some("720/720 sectors (100%)".into())).unwrap(), "Disk 1 of 4 · 720/720 sectors (100%)");
        assert_eq!(app.batch_tags(), vec!["Lotus 1-2-3".to_string()]);
        app.batch_disk_done(Ok("Lotus 1-2-3-disk1.img".into()), "720/720 sectors (100%)".into());
        assert_eq!(app.read_out_path(), set_dir.join("Lotus 1-2-3-disk2.img"));

        // Disk 2 fails: it stays current, and the prompt offers a retry.
        app.batch_disk_done(Err("Track 0 not found".into()), String::new());
        let text = screen_text(&mut app);
        assert!(text.contains("Disk 2 didn't read"), "{text}");
        assert!(text.contains("Track 0 not found"), "{text}");
        // …then reads on the retry.
        app.batch_disk_done(Ok("Lotus 1-2-3-disk2.img".into()), "720/720 sectors (100%)".into());
        // Disk 3 is skipped, disk 4 reads.
        app.test_key(KeyCode::Char('s'), KeyModifiers::NONE);
        app.batch_disk_done(Ok("Lotus 1-2-3-disk4.img".into()), "719/720 sectors (99%)".into());

        let batch = app.batch.clone().unwrap();
        assert!(batch.finished());
        assert_eq!(batch.results.iter().map(|r| (r.disk, r.ok)).collect::<Vec<_>>(),
                   vec![(1, true), (2, true), (3, false), (4, true)]);
        let text = screen_text(&mut app);
        assert!(text.contains("3 of 4 disks read."), "{text}");
        assert!(text.contains("skipped"), "{text}");
        assert!(!text.contains("Track 0 not found"), "a retried disk shows its latest result");

        // Enter opens the set's folder in the Library.
        app.test_key(KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(app.screen, Screen::Library);
        assert_eq!(app.lib_subpath, PathBuf::from("PC/Lotus 1-2-3"));
        assert!(app.batch.is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Esc part-way ends the set and shows what was read.
    #[test]
    fn esc_ends_the_set_early() {
        let mut app = App::new(crate::app::test_core());
        app.batch = Some(BatchRead {
            name: "Set".into(),
            count: 3,
            dir: std::env::temp_dir(),
            next: 1,
            results: Vec::new(),
            stopped: false,
        });
        app.screen = Screen::BatchPrompt;
        app.batch_disk_done(Ok("Set-disk1.img".into()), String::new());
        app.test_key(KeyCode::Esc, KeyModifiers::NONE);
        assert!(app.batch.as_ref().unwrap().finished());
        assert!(screen_text(&mut app).contains("1 of 3 disks read."));
        app.test_key(KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(app.screen, Screen::Menu);
        assert!(app.batch.is_none());
    }
}

#[cfg(test)]
mod disk_test_screens {
    use super::*;
    use gwm_core::disk_test::{Geometry, PassResult, SectorAt};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn screen_text(app: &mut App) -> String {
        let mut t = Terminal::new(TestBackend::new(110, 36)).unwrap();
        t.draw(|f| crate::ui::render(app, f)).unwrap();
        let buf = t.backend().buffer().clone();
        (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Media list → drive → an erase confirmation that Esc backs out of.
    /// Nothing here starts the test itself: that would write to the drive.
    #[test]
    fn media_pick_leads_to_an_erase_confirmation() {
        if gwm_core::disk_test::geometry("ibm.360").is_none() {
            return; // no gw definitions on this machine (CI)
        }
        let mut app = App::new(crate::app::test_core());
        app.flow = Flow::DiskTest;
        app.screen = Screen::TestMedia;
        let text = screen_text(&mut app);
        assert!(text.contains("What kind of disk is it?") && text.contains("Other format…"), "{text}");
        // Down to "5.25" DD · 40 track, double-sided (360 KB)".
        for _ in 0..4 {
            app.test_key(KeyCode::Down, KeyModifiers::NONE);
        }
        app.test_key(KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(app.chosen_format, "ibm.360");
        assert_eq!(app.screen, Screen::DrivePicker);
        app.test_key(KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(app.screen, Screen::TestConfirm);
        let text = screen_text(&mut app);
        assert!(text.contains("This ERASES everything on the disk in drive"), "{text}");
        assert!(text.contains("40 tracks × 2 sides · 720 sectors"), "{text}");
        app.test_key(KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(app.screen, Screen::DrivePicker);
        assert!(app.test_job.is_none(), "backing out never starts a test");
        app.test_key(KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(app.screen, Screen::TestMedia);
    }

    /// A formats the test can't build a reference for is turned away up front.
    #[test]
    fn non_ibm_formats_are_refused_before_the_drive_is_touched() {
        let mut app = App::new(crate::app::test_core());
        app.chosen_format = "amiga.amigados".to_string();
        app.screen = Screen::TestMedia;
        app.choose_test_format();
        assert_eq!(app.screen, Screen::TestMedia);
        assert!(app.notice.as_deref().unwrap_or("").contains("can't be media-tested"));
    }

    #[test]
    fn result_screen_shows_verdict_track_map_and_bad_sectors() {
        let geom = Geometry { cyls: 40, heads: 2, secs: 9, bps: 512 };
        let mut p1 = PassResult { pass: 1, ..Default::default() };
        p1.retried.insert((20, 1));
        let mut p2 = PassResult { pass: 2, ..Default::default() };
        p2.bad = vec![SectorAt { cyl: 33, head: 0, sector: 4 }, SectorAt { cyl: 33, head: 0, sector: 5 }];
        let mut app = App::new(crate::app::test_core());
        app.test_media_label = "5.25\" DD · 40 track, double-sided (360 KB)".into();
        app.test_job = Some(DiskTestJob::finished_for_test("ibm.360", geom, vec![p1, p2]));
        app.screen = Screen::TestDone;
        let text = screen_text(&mut app);
        assert!(text.contains("Bad disk"), "{text}");
        assert!(text.contains("Pass 1 (random data)  all data correct; 1 track needed re-reads"), "{text}");
        assert!(text.contains("Pass 2 (inverse pattern)  2 sectors didn't come back as written"), "{text}");
        assert!(text.contains("33.0:4  33.0:5"), "{text}");
        let side0 = text.lines().find(|l| l.contains("side 0")).unwrap();
        assert_eq!(side0.matches('✗').count(), 1, "one bad track on side 0: {side0}");
        let side1 = text.lines().find(|l| l.contains("side 1")).unwrap();
        assert_eq!(side1.matches('▒').count(), 1, "{side1}");
    }
}

#[cfg(test)]
mod condition_screens {
    use super::*;
    use crate::condition_job::ConditionJob;
    use gwm_core::disk_test::{ConditionEnd, ConditionRound, Geometry, PassResult, SectorAt};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use std::collections::{BTreeMap, BTreeSet};

    const G: Geometry = Geometry { cyls: 40, heads: 2, secs: 9, bps: 512 };

    fn screen_text(app: &mut App) -> String {
        let mut t = Terminal::new(TestBackend::new(110, 40)).unwrap();
        t.draw(|f| crate::ui::render(app, f)).unwrap();
        let buf = t.backend().buffer().clone();
        (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn tested_app() -> App {
        let mut p = PassResult { pass: 1, ..Default::default() };
        p.bad = vec![SectorAt { cyl: 33, head: 0, sector: 4 }];
        p.retried.insert((20, 1));
        let mut app = App::new(crate::app::test_core());
        app.chosen_drive = "a".into();
        app.test_job = Some(DiskTestJob::finished_for_test("ibm.360", G, vec![p, PassResult { pass: 2, ..Default::default() }]));
        app.screen = Screen::TestDone;
        app
    }

    /// `c` from a flagged test → confirm (with the tracks and a cycle limit),
    /// and Esc backs out without starting anything.
    #[test]
    fn c_offers_repair_for_flagged_tracks_only() {
        let mut app = tested_app();
        assert!(screen_text(&mut app).contains("c repair the flagged tracks (experimental)"));
        app.test_key(KeyCode::Char('c'), KeyModifiers::NONE);
        assert_eq!(app.screen, Screen::ConditionConfirm);
        let text = screen_text(&mut app);
        assert!(text.contains("2 tracks (cyl.side)  20.1  33.0"), "{text}");
        assert!(text.contains("Cycle limit            ◂ 20 ▸"), "{text}");
        assert!(text.contains("Erase before each write  [x]"), "{text}");
        app.test_key(KeyCode::Char('e'), KeyModifiers::NONE);
        assert!(!app.condition_erase);
        assert!(screen_text(&mut app).contains("Erase before each write  [ ]"));
        app.test_key(KeyCode::Char('e'), KeyModifiers::NONE);
        assert!(app.condition_erase);
        for _ in 0..30 {
            app.test_key(KeyCode::Left, KeyModifiers::NONE);
        }
        assert_eq!(app.condition_rounds, 1);
        for _ in 0..80 {
            app.test_key(KeyCode::Right, KeyModifiers::NONE);
        }
        assert_eq!(app.condition_rounds, 50);
        app.test_key(KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(app.screen, Screen::TestDone);
        assert!(app.condition_job.is_none());

        // A clean test has nothing to repair.
        let mut clean = tested_app();
        clean.test_job.as_mut().unwrap().passes = vec![PassResult::default()];
        clean.test_key(KeyCode::Char('c'), KeyModifiers::NONE);
        assert_eq!(clean.screen, Screen::TestDone);
    }

    /// Hang notes stay on screen at 80 columns: short lines, and only the
    /// latest two plus a count when a disk keeps hanging.
    #[test]
    fn hang_notes_fit_and_are_capped() {
        use gwm_core::disk_test::TrackOutcome;
        let mut app = tested_app();
        let start: BTreeSet<_> = [(3, 0)].into_iter().collect();
        let outcomes: BTreeMap<(u32, u32), TrackOutcome> = [((3, 0), TrackOutcome::Failed)].into_iter().collect();
        let mut job = ConditionJob::finished_for_test(G, false, start, outcomes, BTreeSet::new(), vec![], ConditionEnd::Stopped, 20);
        job.notes = (1..=5).map(|c| format!("Cycle {c}: device hung erasing — reset, retried")).collect();
        app.condition_job = Some(job);
        app.screen = Screen::ConditionDone;
        let mut t = Terminal::new(TestBackend::new(80, 40)).unwrap();
        t.draw(|f| crate::ui::render(&mut app, f)).unwrap();
        let buf = t.backend().buffer().clone();
        let text: Vec<String> = (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol().to_string()).collect())
            .collect();
        let notes: Vec<&String> = text.iter().filter(|l| l.contains("! ")).collect();
        assert_eq!(notes.len(), 3, "{text:#?}");
        assert!(notes[0].contains("3 earlier hangs recovered"));
        assert!(notes[1].contains("Cycle 4: device hung erasing — reset, retried"));
        assert!(notes[2].contains("Cycle 5: device hung erasing — reset, retried "), "{}", notes[2]);
        assert!(notes[2].trim_end().ends_with('│'), "the whole line fits inside the box: {}", notes[2]);
    }

    /// A whole-disk repair: tracks good on the first write aren't "repairs";
    /// the confirmed ones are listed with the cycle they started reading good
    /// on, relapses are noted, and the ones that never held are called out.
    #[test]
    fn whole_disk_result_lists_repairs_and_failures() {
        use gwm_core::disk_test::TrackOutcome;
        let mut app = tested_app();
        let start: BTreeSet<_> = gwm_core::disk_test::all_tracks(&G);
        let mut outcomes: BTreeMap<(u32, u32), TrackOutcome> =
            start.iter().map(|&t| (t, TrackOutcome::GoodFirstTime)).collect();
        outcomes.insert((33, 0), TrackOutcome::Failed);
        outcomes.insert((20, 1), TrackOutcome::Repaired { cycle: 3 });
        outcomes.insert((21, 1), TrackOutcome::Repaired { cycle: 2 });
        let relapsed: BTreeSet<_> = [(20, 1)].into_iter().collect();
        let r = |round, tracks, healed, bad, retried| ConditionRound { round, tracks, healed, bad_sectors: bad, retried, ..Default::default() };
        let mut history = vec![r(1, 80, 77, 5, 2), r(2, 3, 1, 3, 1), r(3, 2, 1, 2, 0)];
        history.extend((4..=20).map(|n| r(n, 1, 0, 2, 0)));
        app.condition_job = Some(ConditionJob::finished_for_test(G, true, start, outcomes, relapsed, history, ConditionEnd::CycleLimit, 20));
        app.screen = Screen::ConditionDone;
        let text = screen_text(&mut app);
        assert!(text.contains("1 track still failed after 20 cycles"), "{text}");
        assert!(text.contains("77 tracks were good on the first write. 3 needed repair: 2 repaired, 1 still failing."), "{text}");
        assert!(text.contains("Repaired (cyl.side, on cycle)  20.1 (3)  21.1 (2)"), "{text}");
        assert!(text.contains("Still failing (cyl.side)  33.0"), "{text}");
        assert!(text.contains("Read good, then failed again while confirming (1 track)  20.1"), "{text}");
        // Enter goes to a full test confirmation, not straight to writing.
        app.test_key(KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(app.screen, Screen::TestConfirm);
        assert!(!app.repair_mode);
    }
}

#[cfg(test)]
mod repair_entry {
    use super::*;
    use gwm_core::disk_test::{Geometry, PassResult};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn screen_text(app: &mut App) -> String {
        let mut t = Terminal::new(TestBackend::new(110, 36)).unwrap();
        t.draw(|f| crate::ui::render(app, f)).unwrap();
        let buf = t.backend().buffer().clone();
        (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// It's on the main menu, under Diagnostic / Repair, with its own letter.
    #[test]
    fn repair_is_a_visible_menu_item() {
        let mut app = App::new(crate::app::test_core());
        app.screen = Screen::Menu;
        let text = screen_text(&mut app);
        assert!(text.contains("Repair / condition a disk"), "{text}");
        assert_eq!(menu_position(16), (1, 1), "second in Diagnostic / Repair");
    }

    /// Same media pick, but repair wording and a round limit on the confirm.
    /// (Starting it would erase the disk in the drive, so the test stops at
    /// the confirmation.)
    #[test]
    fn repair_flow_confirms_with_a_round_limit() {
        if gwm_core::disk_test::geometry("ibm.720").is_none() {
            return; // no gw definitions on this machine (CI)
        }
        let mut app = App::new(crate::app::test_core());
        // The menu letter for it, then what enter_disk_repair sets up (the real
        // entry refuses without a probed device, which tests never touch).
        assert_eq!(MENU_KEYS[16], 'o');
        app.repair_mode = true;
        app.flow = Flow::DiskTest;
        app.screen = Screen::TestMedia;
        assert!(screen_text(&mut app).contains("Repair a disk (experimental)"));
        app.test_key(KeyCode::Down, KeyModifiers::NONE);
        app.test_key(KeyCode::Enter, KeyModifiers::NONE); // 3.5" DD
        app.test_key(KeyCode::Enter, KeyModifiers::NONE); // drive
        assert_eq!(app.screen, Screen::TestConfirm);
        let text = screen_text(&mut app);
        assert!(text.contains("Cycle limit  ◂ 20 ▸"), "{text}");
        assert!(text.contains("Erase before each write  [x]"), "{text}");
        assert!(text.contains("rewritten with its bits flipped"), "{text}");
        assert!(!text.contains("Pass 1 writes"), "repair doesn't run the two-pass test: {text}");
        app.test_key(KeyCode::Right, KeyModifiers::NONE);
        assert_eq!(app.condition_rounds, 21);
        app.test_key(KeyCode::Esc, KeyModifiers::NONE);
        assert!(app.test_job.is_none());
    }

    /// The repair entry never runs a test first: a finished test in repair
    /// mode just shows its result (no conditioning is started behind it).
    #[test]
    fn a_test_never_chains_into_repair() {
        let mut app = App::new(crate::app::test_core());
        app.repair_mode = true;
        let geom = Geometry { cyls: 80, heads: 2, secs: 9, bps: 512 };
        let mut p = PassResult { pass: 1, ..Default::default() };
        p.retried.insert((3, 0));
        app.test_job = Some(DiskTestJob::finished_for_test("ibm.720", geom, vec![p]));
        app.test_finished();
        assert_eq!(app.screen, Screen::TestDone);
        assert!(app.condition_job.is_none());
    }
}

#[cfg(test)]
mod batch_write {
    use super::*;
    use gwm_core::models::{MediaItem, MediaKind, Source};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn screen_text(app: &mut App) -> String {
        let mut t = Terminal::new(TestBackend::new(110, 34)).unwrap();
        t.draw(|f| crate::ui::render(app, f)).unwrap();
        let buf = t.backend().buffer().clone();
        (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn item(path: &Path, format: Option<&str>) -> MediaItem {
        MediaItem {
            id: 1,
            kind: MediaKind::Image,
            path: path.to_string_lossy().into_owned(),
            format: format.map(str::to_string),
            system: None,
            size_bytes: 0,
            sha256: None,
            source: Source::Import,
            remote_id: None,
            tags: Vec::new(),
            notes: None,
            fs_format: None,
            fs_driver: None,
            created_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn natural_order_counts_like_people_do() {
        let mut v = vec!["Set-disk10.img", "set-disk2.img", "Set-disk1.img", "Set-disk02b.img"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, ["Set-disk1.img", "set-disk2.img", "Set-disk02b.img", "Set-disk10.img"]);
    }

    /// A sample folder of images. `tag` keeps each test's folder its own: the
    /// tests run in parallel, and one cleaning up must not pull the floor out
    /// from under another (it did, on CI).
    fn setup(tag: &str) -> (App, PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("gwm-bwrite-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("Games");
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["Set-disk10.img", "Set-disk2.img", "Set-disk1.scp", "Set-disk1.readmap.bmp", "Set-disk2.txt", "TRS00.0.raw", "boot.td0"] {
            std::fs::write(dir.join(f), "x").unwrap();
        }
        let mut app = App::new(crate::app::test_core());
        app.core.paths.library_dir = root.clone();
        app.library = vec![item(&dir.join("Set-disk2.img"), Some("ibm.720"))];
        app.formats = vec!["ibm.720".to_string(), "ibm.360".to_string()];
        (app, root, dir)
    }

    /// The folder's images in natural order, with the plan a single write
    /// would pick; sidecars and KryoFlux streams left out.
    #[test]
    fn candidates_are_ordered_filtered_and_planned() {
        let (app, root, dir) = setup("candidates");
        let c = app.bwrite_candidates(&dir);
        let names: Vec<String> = c.iter().map(|f| file_name(&f.path)).collect();
        assert_eq!(names, ["boot.td0", "Set-disk1.scp", "Set-disk2.img", "Set-disk10.img"]);
        let plans: Vec<&WritePlan> = c.iter().map(|f| &f.plan).collect();
        assert_eq!(
            plans,
            [&WritePlan::Container, &WritePlan::Flux, &WritePlan::Format("ibm.720".into()), &WritePlan::NeedsFormat]
        );
        assert!(c.iter().all(|f| f.chosen), "ticked by default");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Folder → tick → one format question for the unknown image → drive →
    /// per-disk prompt that names the disk and says it erases. Writes are fed
    /// in as outcomes: nothing here presses `y`, so the drive is never touched.
    #[test]
    fn choose_files_then_write_disk_by_disk() {
        let (mut app, root, dir) = setup("flow");
        let key = |app: &mut App, k| app.test_key(k, KeyModifiers::NONE);
        app.bwrite_folder_chosen(dir.clone());
        assert_eq!(app.screen, Screen::BatchWriteSelect);
        let text = screen_text(&mut app);
        assert!(text.contains("4 of 4 ticked"), "{text}");
        assert!(text.contains("Set-disk10.img   format not known — asked once"), "{text}");

        // Untick boot.td0 (row 0); order renumbers.
        key(&mut app, KeyCode::Char(' '));
        assert_eq!(app.bwrite_chosen().len(), 3);
        let text = screen_text(&mut app);
        assert!(text.contains("[ ]     boot.td0"), "{text}");
        assert!(text.contains("[x]  1. Set-disk1.scp"), "{text}");
        // a = none (not all ticked → all), then a again = none.
        key(&mut app, KeyCode::Char('a'));
        assert_eq!(app.bwrite_chosen().len(), 4);
        key(&mut app, KeyCode::Char('a'));
        assert!(app.bwrite_chosen().is_empty());
        key(&mut app, KeyCode::Enter);
        assert_eq!(app.screen, Screen::BatchWriteSelect, "nothing ticked → stays");
        key(&mut app, KeyCode::Char('a'));
        key(&mut app, KeyCode::Char(' ')); // untick boot.td0 again

        // Enter: Set-disk10 has no format → asked once. Esc backs out cleanly.
        key(&mut app, KeyCode::Enter);
        assert_eq!(app.screen, Screen::FormatPicker);
        key(&mut app, KeyCode::Esc);
        assert_eq!(app.screen, Screen::BatchWriteSelect);
        assert!(app.bwrite.is_none());
        key(&mut app, KeyCode::Enter);
        key(&mut app, KeyCode::Enter); // pick ibm.720 for the set
        assert_eq!(app.screen, Screen::DrivePicker);
        assert_eq!(app.bwrite.as_ref().unwrap().fallback_format.as_deref(), Some("ibm.720"));
        key(&mut app, KeyCode::Enter);
        assert_eq!(app.screen, Screen::BatchWritePrompt);
        let text = screen_text(&mut app);
        assert!(text.contains("Put disk 1 of 3 (Set-disk1.scp) in drive A."), "{text}");
        assert!(text.contains("This ERASES the disk. Press y to write it."), "{text}");
        assert!(text.contains("flux · exact copy, read back"), "{text}");

        // Disk 1 written and read back fine; disk 2 fails, then works; 3 skipped.
        app.write_outcome = Some(Ok("Set-disk1.scp".into()));
        app.verify_result = Some((true, "Read back 720/720 sectors".into()));
        app.bwrite_disk_done();
        app.write_outcome = Some(Err("Track 0 not found".into()));
        app.bwrite_disk_done();
        let text = screen_text(&mut app);
        assert!(text.contains("Disk 2 didn't write"), "{text}");
        app.write_outcome = Some(Ok("Set-disk2.img".into()));
        app.bwrite_disk_done();
        key(&mut app, KeyCode::Char('s'));
        let text = screen_text(&mut app);
        assert!(text.contains("2 of 3 disks written."), "{text}");
        assert!(text.contains("Set-disk1.scp  written · Read back 720/720 sectors"), "{text}");
        assert!(text.contains("Set-disk2.img  written · verified by gw"), "{text}");
        assert!(text.contains("Set-disk10.img  skipped"), "{text}");
        key(&mut app, KeyCode::Enter);
        assert_eq!(app.screen, Screen::Menu);
        assert!(app.bwrite.is_none());
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod insert_many {
    use super::*;

    /// Space ticks, Enter inserts every ticked file (one attempt each, one
    /// report); with nothing ticked Enter keeps its old meaning. The image here
    /// doesn't exist, so every insert fails — which proves each ticked file was
    /// tried without needing a filesystem tool on the test machine.
    #[test]
    fn enter_inserts_all_ticked_files_and_reports_failures() {
        let root = std::env::temp_dir().join(format!("gwm-insert-many-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        for f in ["A.TXT", "B.TXT", "C.TXT"] {
            std::fs::write(root.join(f), "x").unwrap();
        }
        let mut app = App::new(crate::app::test_core());
        app.browse_driver = FsKind::Trs;
        app.browse_image = root.join("missing.dmk");
        app.file_browse_mode = FileBrowseMode::InsertFile;
        app.file_browser = Some(FileBrowser::new(root.clone()));
        app.screen = Screen::FileBrowse;
        let key = |app: &mut App, k| app.test_key(k, KeyModifiers::NONE);

        key(&mut app, KeyCode::Char(' ')); // A.TXT
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Char(' ')); // C.TXT
        let fb = app.file_browser.as_ref().unwrap();
        assert_eq!(fb.picked, vec![root.join("A.TXT"), root.join("C.TXT")]);
        assert!(fb.filter.is_empty(), "Space ticks rather than typing into Find");

        key(&mut app, KeyCode::Enter);
        assert!(app.file_browser.is_none(), "the picker closes");
        let notice = app.notice.clone().unwrap_or_default();
        assert!(notice.starts_with("Inserted 0 of 2 — A.TXT failed"), "{notice}");
        assert!(notice.ends_with("(and 1 more)"), "{notice}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The storage-folder picker still types a space into Find.
    #[test]
    fn folder_picker_keeps_space_for_typing() {
        let mut app = App::new(crate::app::test_core());
        app.file_browse_mode = FileBrowseMode::PickDir;
        app.file_browser = Some(FileBrowser::new(std::env::temp_dir()));
        app.screen = Screen::FileBrowse;
        app.test_key(KeyCode::Char('a'), KeyModifiers::NONE);
        app.test_key(KeyCode::Char(' '), KeyModifiers::NONE);
        assert_eq!(app.file_browser.as_ref().unwrap().filter, "a ");
    }
}
