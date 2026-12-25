//! A directory on disk as an `ObjectSource` (#659, ADR-0005 decision 1).
//!
//! A Zarr store is a **directory**, not a file: a key per metadata document and
//! a key per chunk, laid out as nested folders. Every other container this addon
//! opens is one file the extension hands over as a `Buffer`, so this is the one
//! place the host reads from the filesystem itself — which ADR-0005 puts on the
//! host deliberately, and `planned/02-trait-seams.md` names as napi's job
//! ("the napi host may implement it over `std::fs`, because napi is the host").
//!
//! # Lazy, not slurped
//!
//! The obvious implementation reads the whole tree into a
//! `MemoryObjects` at open. That is wrong for the
//! thing this exists to read: a store's chunks are the bulk of it, a viewer
//! looks at one slice, and the metadata documents that describe the whole
//! hierarchy are a few kilobytes. So a `get` is one `read`, and nothing is held
//! but the root path.
//!
//! # Why `list_children` and not `list`
//!
//! `list` returns every key beneath a prefix, which for a
//! directory means walking the whole tree — every chunk of every array — to find
//! a handful of metadata documents. `list_children` returns the immediate
//! children, which is one `read_dir`, and the store walker descends through it
//! (#708). Overriding it is the entire reason a directory-backed source is cheap
//! to open: on a store with a million chunks, opening reads the directories the
//! groups live in and never enumerates a chunk.
//!

use fieldglass::quoted;
use std::borrow::Cow;
use std::path::{Path, PathBuf};

use fieldglass::{ByteRange, FieldglassError, ObjectSource};

/// The documents whose presence makes a directory a Zarr store.
///
/// Both editions, and both layouts of each: a v2 store roots at `.zgroup` (a
/// hierarchy) or `.zarray` (a single array), a v3 store at `zarr.json`.
/// `.zmetadata` is consolidated v2 metadata, which is a store even when the
/// root `.zgroup` sits beside it.
///
/// **Not the `.zarr` extension**, which is a convention and not a guarantee:
/// stores are routinely named `something.zarr`, and just as routinely not.
pub(crate) const ROOT_MARKERS: [&str; 4] = ["zarr.json", ".zmetadata", ".zgroup", ".zarray"];

/// Whether `root` looks like the root of a Zarr store.
///
/// A cheap, honest check: the presence of a root metadata document. It is what
/// lets the extension tell a user "that folder is not a Zarr store" instead of
/// opening an empty editor — which is the failure the issue asks to avoid.
pub(crate) fn is_store_root(root: &Path) -> bool {
    ROOT_MARKERS.iter().any(|name| root.join(name).is_file())
}

/// Whether one `/`-separated segment of a key names a child of the folder it
/// is pushed onto, and nothing else, on any platform (#1867).
///
/// The rule is the union of what Linux, macOS and Windows would read as
/// leaving the folder, applied everywhere, because a store is read by whichever
/// host the user runs and the tests run on Linux:
///
/// - Empty, `.` and `..`, and on Windows any name that becomes one of them once
///   its trailing dots and spaces are trimmed (`...`, `.. `), which Windows
///   does to a path's names. The same holds for the part before a `:`, since
///   on NTFS `..:x` names a stream of the parent folder.
/// - A NUL byte, which no filesystem stores in a name, so the key reads as
///   absent rather than as an IO error.
/// - A separator of either spelling, which would make one segment two names.
/// - A Windows drive (`C:`, `C:x`). `PathBuf::push` of a path with a prefix
///   replaces the whole path, so it would read from that drive. Linux reads
///   `C:` as an ordinary name, so the drive form is checked by hand rather
///   than left to `Path::components`.
/// - A Windows reserved device name, which opens a device and not a file in
///   the folder: reading `CON` can wait on console input. See
///   [`is_windows_device_name`].
/// - Anything `Path::components` on this host does not read as exactly this
///   one ordinary name, which catches a prefix or root of the host's own
///   spelling that the cases above do not name.
fn is_plain_segment(segment: &str) -> bool {
    use std::path::Component;

    let before_colon = segment.split(':').next().unwrap_or_default();
    if before_colon.trim_end_matches(['.', ' ']).is_empty() {
        return false;
    }
    if segment.contains('\0') {
        return false;
    }
    if is_windows_device_name(segment) {
        return false;
    }
    if segment.contains(['/', '\\', std::path::MAIN_SEPARATOR]) {
        return false;
    }
    if let [drive, b':', ..] = segment.as_bytes()
        && drive.is_ascii_alphabetic()
    {
        return false;
    }
    let mut components = Path::new(segment).components();
    matches!(
        (components.next(), components.next()),
        (Some(Component::Normal(name)), None) if name == segment
    )
}

/// Whether Windows reads `segment` as one of its reserved device names: `CON`,
/// `PRN`, `AUX`, `NUL`, `CONIN$`, `CONOUT$`, `COM0`–`COM9` and `LPT0`–`LPT9`,
/// the last two also with a superscript `¹`, `²` or `³` (#1867). The list is
/// the one `RtlIsDosDeviceName_U` matches.
///
/// Windows matches the name in any case, with or without an extension, and
/// after trimming trailing dots and spaces, so `nul.txt`, `Con ` and
/// `COM1.zarray` are devices too. The name is the part before the first `.` or
/// `:`, with trailing spaces trimmed. Longer names such as `console` or `com10`
/// are ordinary files.
fn is_windows_device_name(segment: &str) -> bool {
    let stem = segment
        .split(['.', ':'])
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    match stem.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" => true,
        _ => {
            let mut chars = stem.chars();
            let head: String = chars.by_ref().take(3).collect();
            let digit = chars.next();
            (head == "COM" || head == "LPT")
                && chars.next().is_none()
                && digit.is_some_and(|d| d.is_ascii_digit() || matches!(d, '¹' | '²' | '³'))
        }
    }
}

/// Open `path` for reading when it is a plain file, or `None` when it is
/// absent or anything else (#1867).
///
/// Only a plain file is an object. A FIFO at a chunk's key would block the read
/// forever, and a link to `/dev/zero` would read until memory ran out, both on
/// the extension host's thread. So the type is checked twice: on the path
/// before opening, because opening a FIFO for reading itself waits for a
/// writer, and on the open handle, so what is read is what was checked. A
/// directory where a key is expected is also "no object".
fn open_plain_file(path: &Path) -> Result<Option<std::fs::File>, FieldglassError> {
    let absent = |e: &std::io::Error| {
        // Absent is ordinary here: a sparse array stores no object for a
        // chunk that is entirely fill value, and that is the common case
        // rather than a fault.
        matches!(
            e.kind(),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::IsADirectory
        )
    };
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => return Ok(None),
        Err(e) if absent(&e) => return Ok(None),
        Err(e) => return Err(FieldglassError::Io(e)),
    }
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if absent(&e) => return Ok(None),
        Err(e) => return Err(FieldglassError::Io(e)),
    };
    if !file.metadata().map_err(FieldglassError::Io)?.is_file() {
        return Ok(None);
    }
    Ok(Some(file))
}

/// How many levels down a directory link may be.
///
/// Telling whether a link loops back costs a pass over the way to it at every
/// level, so a tree of links a thousand levels deep would hold the extension
/// host for seconds (#2480). A store's groups are a few levels deep.
const MAX_LINK_DEPTH: usize = 128;

/// A directory read as keyed objects.
#[derive(Debug, Clone)]
pub(crate) struct DirectoryObjects {
    root: PathBuf,
}

impl DirectoryObjects {
    /// Read the store rooted at `root`.
    pub(crate) fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The path a key names, or `None` when the key escapes the root.
    ///
    /// **The containment check is the point.** A key comes out of a metadata
    /// document, which is a file somebody else wrote, so `..` in one is an
    /// attacker asking this host to read outside the folder the user chose.
    /// Rejecting the component outright is simpler than canonicalizing and
    /// comparing: no path containing `..` is ever built.
    ///
    /// What this contains is the key *string*. A symlink or junction inside
    /// the store is followed, as it always has been, so a store whose own
    /// folders link elsewhere is read through those links; that is the folder
    /// the user chose, not a name in somebody's document. Listing is the one
    /// exception: a directory link that loops back is not named (see
    /// [`Self::real_ancestors`]).
    ///
    /// Each segment must pass [`is_plain_segment`], on every platform, so a
    /// key is refused the same way whichever host reads it.
    fn path_of(&self, key: &str) -> Option<PathBuf> {
        let mut path = self.root.clone();
        for segment in key.split('/') {
            if !is_plain_segment(segment) {
                return None;
            }
            path.push(segment);
        }
        Some(path)
    }

    /// The real directories that the listing of `prefix` was reached through,
    /// enough of them to tell whether a link there loops back (#2480).
    ///
    /// A symlinked directory is followed, as zarr-python follows it, so that
    /// a group or an array kept elsewhere can be linked into a store. One
    /// whose target holds a directory already on the way to it is different:
    /// it holds itself, and a Zarr hierarchy is a tree (v3 core spec, "Zarr
    /// hierarchy"). Followed, one `a -> .` repeats every node below it until
    /// the system refuses the path, and two of them double at every level.
    ///
    /// The way to `prefix` runs down real directories and jumps at each link.
    /// The last directory before each jump, and the one at the end, hold
    /// every other one on their run in their path, so a link loops back
    /// exactly when its target is a prefix of one of those returned here.
    fn real_ancestors(&self, prefix: &str) -> Vec<PathBuf> {
        let real_of = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.into());
        let mut logical = self.root.clone();
        let mut real = real_of(&logical);
        let mut ends = Vec::new();
        for segment in prefix.split_terminator('/') {
            logical.push(segment);
            if std::fs::symlink_metadata(&logical).is_ok_and(|m| m.is_symlink()) {
                ends.push(std::mem::replace(&mut real, real_of(&logical)));
            } else {
                real.push(segment);
            }
        }
        ends.push(real);
        ends
    }
}

impl ObjectSource for DirectoryObjects {
    fn get(&self, key: &str) -> Result<Option<Cow<'_, [u8]>>, FieldglassError> {
        let Some(path) = self.path_of(key) else {
            // A key that escapes the root is absent, not an error: it is a
            // malformed key in somebody's document, and this seam's answer for
            // "no such object" is `None`.
            return Ok(None);
        };
        let Some(file) = open_plain_file(&path)? else {
            return Ok(None);
        };
        let len = file.metadata().map_err(FieldglassError::Io)?.len();
        // Read at most the length the file had when it was opened, so a file
        // that grows while it is read cannot read without end. The room is
        // reserved with `try_reserve_exact`, as `std::fs::read` does, so a
        // sparse file that states terabytes is an error and not an abort.
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(usize::try_from(len).unwrap_or(usize::MAX))
            .map_err(|e| {
                FieldglassError::Io(std::io::Error::new(std::io::ErrorKind::OutOfMemory, e))
            })?;
        std::io::Read::read_to_end(&mut std::io::Read::take(file, len), &mut bytes)
            .map_err(FieldglassError::Io)?;
        Ok(Some(Cow::Owned(bytes)))
    }

    /// The file's length from its metadata, without reading it: a shard's
    /// index is found from its size, and a shard can be hundreds of MB
    /// (#1123).
    fn object_size(&self, key: &str) -> Result<Option<u64>, FieldglassError> {
        let Some(path) = self.path_of(key) else {
            return Ok(None);
        };
        match std::fs::metadata(&path) {
            Ok(meta) if meta.is_file() => Ok(Some(meta.len())),
            Ok(_) => Ok(None),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(FieldglassError::Io(e)),
        }
    }

    /// One seek and one read of exactly `range`, so a shard's index or one
    /// inner chunk is read without the rest of the shard (#1123).
    fn get_range(
        &self,
        key: &str,
        range: ByteRange,
    ) -> Result<Option<Cow<'_, [u8]>>, FieldglassError> {
        use std::io::{Read, Seek, SeekFrom};

        let Some(size) = self.object_size(key)? else {
            return Ok(None);
        };
        let past = || {
            FieldglassError::Parse(format!(
                "bytes {}..+{} of {key} run past its {size} {}",
                range.start,
                range.len,
                if size == 1 { "byte" } else { "bytes" },
                key = quoted(key)
            ))
        };
        if range.end().is_none_or(|end| end > size) {
            return Err(past());
        }
        let len = usize::try_from(range.len).map_err(|_| past())?;
        let Some(path) = self.path_of(key) else {
            return Ok(None);
        };
        let Some(mut file) = open_plain_file(&path)? else {
            return Ok(None);
        };
        file.seek(SeekFrom::Start(range.start))
            .map_err(FieldglassError::Io)?;
        let mut out = vec![0u8; len];
        // A file truncated between the size and the read is short, and
        // `read_exact` says so rather than returning fewer bytes.
        file.read_exact(&mut out).map_err(FieldglassError::Io)?;
        Ok(Some(Cow::Owned(out)))
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>, FieldglassError> {
        // A stack and not recursion, so a deep tree costs heap (#2480).
        let mut out = Vec::new();
        let mut dirs = vec![String::new()];
        while let Some(dir) = dirs.pop() {
            for child in self.list_children(&dir)? {
                if child.ends_with('/') {
                    dirs.push(child);
                } else {
                    out.push(child);
                }
            }
        }
        out.retain(|key| key.starts_with(prefix));
        // The seam promises sorted keys, and `read_dir` promises nothing about
        // order — so two hosts listing one store hand their reader the same
        // sequence only because of this line.
        out.sort_unstable();
        Ok(out)
    }

    fn list_children(&self, prefix: &str) -> Result<Vec<String>, FieldglassError> {
        // One `read_dir`, which is the whole reason this override exists: the
        // default filters `list`, and `list` walks every chunk in the store.
        let dir = if prefix.is_empty() {
            Some(self.root.clone())
        } else {
            self.path_of(prefix.trim_end_matches('/'))
        };
        let Some(dir) = dir else {
            return Ok(Vec::new());
        };
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        // Found once per listing, and only when it holds a linked directory.
        let mut ancestors = None;
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue; // a name that is not UTF-8 is not a Zarr key
            };
            let child = format!("{prefix}{name}");
            if !entry.path().is_dir() {
                out.push(child);
                continue;
            }
            if entry.file_type().is_ok_and(|t| t.is_symlink()) {
                if prefix.split_terminator('/').count() >= MAX_LINK_DEPTH {
                    return Err(FieldglassError::WrongLayout(format!(
                        "{key} is a linked directory more than {MAX_LINK_DEPTH} levels down \
                         in this store, so the store is not being walked further",
                        key = quoted(&child)
                    )));
                }
                if let Ok(target) = std::fs::canonicalize(entry.path())
                    && ancestors
                        .get_or_insert_with(|| self.real_ancestors(prefix))
                        .iter()
                        .any(|dir| dir.starts_with(&target))
                {
                    continue;
                }
            }
            out.push(format!("{child}/"));
        }
        out.sort_unstable();
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fieldglass::MemoryObjects;

    /// A committed Zarr fixture store, by a path relative to the crate dir.
    fn fixture(name: &str) -> PathBuf {
        PathBuf::from(format!("../fieldglass-zarr/tests/fixtures/stores/{name}"))
    }

    #[test]
    fn a_store_root_is_recognized_by_its_metadata_and_not_its_name() {
        // Every committed store, whatever it is called — none of them ends
        // `.zarr`, which is the point: the convention is not the guarantee.
        for name in ["v2_nested", "v2_slash", "v3_nested", "cf_v2", "cf_v3"] {
            assert!(is_store_root(&fixture(name)), "{name} is a store");
        }
        // A directory of fixtures is not a store, and neither is one that does
        // not exist.
        assert!(!is_store_root(&PathBuf::from(
            "../fieldglass-zarr/tests/fixtures"
        )));
        assert!(!is_store_root(&PathBuf::from("../nowhere-at-all")));

        // **An array's own directory _is_ a store**, and deliberately: `.zarray`
        // at the root is a single-array store, which is why it is a marker. So a
        // user who picks `store.zarr/temp` instead of `store.zarr` gets that one
        // array rather than an error — a better answer than refusing, and the
        // reason this is asserted rather than left to be discovered.
        assert!(is_store_root(&fixture("v2_slash/temp")));
    }

    #[test]
    fn a_directory_reads_the_same_keys_an_in_memory_store_holds() {
        let root = fixture("v2_slash");
        let dir = DirectoryObjects::new(&root);

        // The oracle: the same tree slurped into memory, which is what this
        // replaces. Built here rather than reusing the crate's own loader, so
        // the two do not share a walk.
        let mut entries = Vec::new();
        fn slurp(root: &Path, at: &Path, out: &mut Vec<(String, Vec<u8>)>) {
            for e in std::fs::read_dir(at).expect("readable").flatten() {
                let p = e.path();
                if p.is_dir() {
                    slurp(root, &p, out);
                } else {
                    let key = p
                        .strip_prefix(root)
                        .expect("under the root")
                        .components()
                        .map(|c| c.as_os_str().to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                        .join("/");
                    out.push((key, std::fs::read(&p).expect("readable")));
                }
            }
        }
        slurp(&root, &root, &mut entries);
        let memory = MemoryObjects::from_iter(entries.clone());

        assert_eq!(
            dir.list("").expect("lists"),
            memory.list("").expect("lists")
        );
        for (key, bytes) in &entries {
            assert_eq!(
                dir.get(key).expect("reads").map(Cow::into_owned),
                Some(bytes.clone()),
                "{key} differed"
            );
        }
        // Absence is ordinary, not an error: a sparse array's missing chunk.
        assert!(dir.get("temp/9.9").expect("absent, not broken").is_none());
        assert!(dir.get("no/such/key").expect("absent").is_none());
        // A directory where a key is expected is also "no object".
        assert!(
            dir.get("temp")
                .expect("a directory is not an object")
                .is_none()
        );
    }

    /// `list_children` is one `read_dir`, and that is measurable: it must not
    /// name anything below the prefix.
    ///
    /// This is the property the whole override exists for (#708). The default
    /// filters `list`, which walks every chunk in the store — so on a real store
    /// opening would enumerate the data to find the metadata.
    #[test]
    fn listing_children_names_one_level_and_not_the_tree() {
        let dir = DirectoryObjects::new(fixture("v2_slash"));

        assert_eq!(
            dir.list_children("").expect("lists"),
            [".zattrs", ".zgroup", "sub/", "temp/"]
        );
        // The array's own documents and its chunk rows as directories — not the
        // four chunks two levels down, which `list` would have named.
        assert_eq!(
            dir.list_children("temp/").expect("lists"),
            ["temp/.zarray", "temp/.zattrs", "temp/0/", "temp/1/"]
        );
        let whole = dir.list("temp/").expect("lists");
        assert!(
            whole.iter().any(|k| k == "temp/0/0"),
            "the chunks are there to be found: {whole:?}"
        );
        assert!(
            !dir.list_children("temp/")
                .expect("lists")
                .iter()
                .any(|k| k.contains("0/0")),
            "and `list_children` does not name them"
        );
        // A prefix that is not a directory lists nothing rather than failing.
        assert!(
            dir.list_children("temp/.zarray/")
                .expect("not a dir")
                .is_empty()
        );
        assert!(dir.list_children("nowhere/").expect("absent").is_empty());
    }

    /// A range past a file's end names the key in double quotes (#1648).
    #[test]
    fn a_range_past_the_end_names_the_key_in_double_quotes() {
        let dir = DirectoryObjects::new(fixture("v2_slash"));
        let err = dir
            .get_range("temp/.zarray", ByteRange::new(0, u64::MAX / 2))
            .expect_err("far past the end");
        assert!(
            err.to_string().contains("of \"temp/.zarray\" run past its"),
            "{err}"
        );
    }

    /// A key cannot name a path outside the directory the user chose.
    ///
    /// Keys come out of metadata documents, which are files somebody else wrote,
    /// so `..` in one is that author asking this host to read outside the folder.
    /// Refused as *absent*, which is this seam's answer for "no such object" —
    /// and refused by never building the path, so there is no canonicalize-then-
    /// open window to race.
    #[test]
    fn a_key_cannot_escape_the_root() {
        let dir = DirectoryObjects::new(fixture("v2_slash"));
        // The sibling store really is there, so these would read something if
        // the guard were absent.
        assert!(fixture("v2_nested/.zgroup").is_file());

        for escape in [
            "../v2_nested/.zgroup",
            "sub/../../v2_nested/.zgroup",
            "./.zgroup",
            "..",
            "sub//.zgroup",
        ] {
            assert!(
                dir.get(escape).expect("refused as absent").is_none(),
                "{escape} was served"
            );
            assert!(
                dir.list_children(escape).expect("refused").is_empty(),
                "{escape} was listed"
            );
        }
        // And the honest key for the same document still reads, or the guard
        // would be refusing everything and proving nothing.
        assert!(dir.get(".zgroup").expect("reads").is_some());
    }

    /// A key segment that Windows reads as a drive, a root, a parent folder or
    /// a device is refused on every platform (#1867).
    ///
    /// On Windows, `PathBuf::push` of a path with a drive prefix replaces the
    /// whole path, so a segment `C:` would read from that drive rather than
    /// from the store. Linux reads `C:` as an ordinary name, so the rule is
    /// asserted on `path_of` itself: a test of `get` here would pass with or
    /// without the guard, because no such file exists under the fixture.
    #[test]
    fn a_key_segment_windows_reads_as_a_prefix_parent_or_device_is_refused() {
        let dir = DirectoryObjects::new(fixture("v2_slash"));
        for escape in [
            // A drive, bare and drive-relative, in either case and at any depth.
            "C:",
            "c:",
            "C:x",
            "C:..",
            "sub/C:",
            "sub/Z:.zgroup",
            // Verbatim and device prefixes, and an absolute path in one segment.
            r"\\?\C:",
            r"\\?\C:\Windows",
            r"\\.\C:",
            r"C:\Windows\win.ini",
            r"\Windows",
            // A UNC share: as a key it starts with empty segments, and as one
            // segment it holds backslashes.
            "//server/share/.zgroup",
            r"\\server\share",
            // An absolute key.
            "/etc/passwd",
            // Windows trims trailing dots and spaces from a name, so these
            // read as `.` or `..` there.
            "...",
            ".. ",
            "sub/. ",
            " ",
            "sub/../.",
            // Windows reserved device names, in any case, with or without an
            // extension, and with trailing dots or spaces.
            "CON",
            "con",
            "Con ",
            "PRN",
            "aux",
            "nul.txt",
            "NUL.",
            "sub/nul",
            "COM0",
            "COM1.zarray",
            "com9",
            "LPT1",
            "lpt0.json",
            "COM¹",
            "lpt³.x",
            "CON:x",
            "nul .txt",
            "temp/AUX/0",
            "CONIN$",
            "conout$",
            "ConOut$.json",
            "conout$::. .::.dat",
            // The part before a colon is a name too: on NTFS these are streams
            // of the parent folder or of the folder itself.
            "..:x",
            "..::$DATA",
            ". :x",
            ":x",
            "sub/..:y",
            // A NUL byte, which no filesystem stores in a name.
            "a\0b",
            "\0",
            "temp/0\0/0",
        ] {
            assert_eq!(dir.path_of(escape), None, "{escape:?} was given a path");
            assert!(
                dir.get(escape).expect("refused as absent").is_none(),
                "{escape:?} was served"
            );
            assert!(
                dir.list_children(escape).expect("refused").is_empty(),
                "{escape:?} was listed"
            );
        }
        // Names that only look close still resolve, or the rule would refuse
        // real keys: a colon past the first character, a number before one, a
        // name that starts or ends with a dot, and a chunk key.
        for honest in [
            "2020-01-01T00:00",
            "1:2",
            "temp:x",
            ".zgroup",
            "a.",
            "..a",
            "temp/0/0",
            // Names that start like a device but are longer.
            "console",
            "nullable",
            "com10",
            "auxiliary",
            "lpt",
            "COMA",
            "conx.zarray",
            "comé",
            "conin",
            "conout$x",
            "x..:y",
        ] {
            assert!(dir.path_of(honest).is_some(), "{honest:?} was refused");
        }
        assert!(dir.get("temp/0/0").expect("reads").is_some());
    }

    /// Only a plain file is an object: a FIFO, a link to a device and a link to
    /// a directory at a key read as absent, and none of them blocks (#1867).
    ///
    /// A FIFO at a chunk key used to block `get` forever and a link to
    /// `/dev/zero` read until memory ran out, both on the extension host's one
    /// thread. Each read runs on its own thread under a deadline, so a
    /// regression fails here instead of hanging the suite.
    #[cfg(unix)]
    #[test]
    fn a_key_that_is_not_a_plain_file_is_absent_and_does_not_block() {
        use std::sync::mpsc;
        use std::time::Duration;

        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("fieldglass-1867-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("sub")).expect("a directory");
        std::fs::write(root.join("plain"), b"bytes").expect("a file");
        let status = std::process::Command::new("mkfifo")
            .arg(root.join("fifo"))
            .status()
            .expect("mkfifo runs");
        assert!(status.success(), "mkfifo made the FIFO");
        std::os::unix::fs::symlink("/dev/zero", root.join("zero")).expect("a link");
        std::os::unix::fs::symlink(root.join("sub"), root.join("dirlink")).expect("a link");
        std::os::unix::fs::symlink(root.join("plain"), root.join("filelink")).expect("a link");

        let within = |key: &'static str| {
            let dir = DirectoryObjects::new(root.clone());
            let (send, receive) = mpsc::channel();
            std::thread::spawn(move || {
                let got = dir.get(key).map(|o| o.map(Cow::into_owned));
                let size = dir.object_size(key);
                let range = dir
                    .get_range(key, ByteRange::new(0, 1))
                    .map(|o| o.map(Cow::into_owned));
                let _ = send.send((got, size, range));
            });
            receive
                .recv_timeout(Duration::from_secs(10))
                .unwrap_or_else(|_| panic!("reading {key:?} did not finish"))
        };
        for key in ["fifo", "zero", "dirlink", "sub"] {
            let (got, size, range) = within(key);
            assert!(
                got.expect("absent, not an error").is_none(),
                "{key} was read"
            );
            assert_eq!(size.expect("absent"), None, "{key} has a size");
            assert!(range.expect("absent").is_none(), "{key} gave a range");
        }
        // A plain file, and a link to one inside the store, still read, or the
        // check would be refusing everything and proving nothing.
        for key in ["plain", "filelink"] {
            let (got, size, range) = within(key);
            assert_eq!(got.expect("reads").as_deref(), Some(&b"bytes"[..]));
            assert_eq!(size.expect("stats"), Some(5));
            assert_eq!(range.expect("reads").as_deref(), Some(&b"b"[..]));
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// An empty directory of its own under `target`, for a test that needs
    /// links, which a committed fixture cannot hold portably.
    #[cfg(unix)]
    fn scratch(name: &str) -> PathBuf {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("fieldglass-2480-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("a directory");
        root
    }

    /// A linked directory that holds one already on the way to it is not
    /// listed, however it gets back: to itself, to a parent, through a
    /// second link, above the root, or outside the store (#2480).
    #[cfg(unix)]
    #[test]
    fn a_directory_link_that_loops_back_is_not_listed() {
        use std::os::unix::fs::symlink;

        let base = scratch("loops");
        let root = base.join("store");
        for dir in ["store/a", "store/b", "store/sub", "outside/group"] {
            std::fs::create_dir_all(base.join(dir)).expect("a directory");
        }
        symlink(".", root.join("self")).expect("a link");
        symlink(".", root.join("self2")).expect("a link");
        symlink("..", root.join("sub/up")).expect("a link");
        symlink("..", root.join("above")).expect("a link");
        symlink("../b", root.join("a/x")).expect("a link");
        symlink("../a", root.join("b/y")).expect("a link");
        symlink(base.join("outside/group"), root.join("ext")).expect("a link");
        // Back to the folder that holds what `ext` links to, which is only
        // seen by following `ext`.
        symlink("..", base.join("outside/group/back")).expect("a link");

        let dir = DirectoryObjects::new(&root);
        let children = |prefix: &str| dir.list_children(prefix).expect("lists");
        assert_eq!(children(""), ["a/", "b/", "ext/", "sub/"]);
        assert!(children("sub/").is_empty());
        // The first link into the other directory is followed, and the one
        // there that comes back is not.
        assert_eq!(children("a/"), ["a/x/"]);
        assert!(children("a/x/").is_empty());
        assert_eq!(children("b/"), ["b/y/"]);
        assert!(children("b/y/").is_empty());
        assert!(children("ext/").is_empty());
        assert!(dir.list("").expect("lists").is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A store with loops in it opens with each array once. Without the rule,
    /// one link to `.` listed `temp` 40 times, Linux's link limit, and two refused the store
    /// (#2480).
    #[cfg(unix)]
    #[test]
    fn a_store_with_a_link_loop_lists_each_variable_once() {
        use std::os::unix::fs::symlink;

        let root = scratch("store");
        std::fs::write(root.join(".zgroup"), br#"{"zarr_format":2}"#).expect("writes");
        let temp = fixture("v2_slash/temp")
            .canonicalize()
            .expect("the fixture");
        symlink(temp, root.join("temp")).expect("a link");
        symlink(".", root.join("a")).expect("a link");
        symlink(".", root.join("b")).expect("a link");

        let session = fieldglass::Session::open_store(DirectoryObjects::new(&root)).expect("opens");
        let names: Vec<_> = session.variables().into_iter().map(|v| v.name).collect();
        assert_eq!(names, ["temp"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Links that do not loop are followed: an array kept elsewhere, two
    /// links to one directory, and a chunk file that is a link (#2480).
    #[cfg(unix)]
    #[test]
    fn a_link_that_does_not_loop_is_followed() {
        use std::os::unix::fs::symlink;

        let base = scratch("followed");
        let root = base.join("store");
        std::fs::create_dir_all(&root).expect("a directory");
        std::fs::create_dir_all(base.join("shared")).expect("a directory");
        std::fs::write(base.join("shared/0.0"), b"chunk").expect("a file");
        symlink("../shared", root.join("one")).expect("a link");
        symlink("../shared", root.join("two")).expect("a link");
        symlink("../shared/0.0", root.join("chunk")).expect("a link");

        let dir = DirectoryObjects::new(&root);
        assert_eq!(
            dir.list_children("").expect("lists"),
            ["chunk", "one/", "two/"]
        );
        assert_eq!(
            dir.list("").expect("lists"),
            ["chunk", "one/0.0", "two/0.0"]
        );
        assert_eq!(
            dir.get("chunk").expect("reads").as_deref(),
            Some(&b"chunk"[..])
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A directory link is followed 128 levels down and refused below that,
    /// by name, whatever it points at (#2480).
    #[cfg(unix)]
    #[test]
    fn a_directory_link_too_far_down_is_refused() {
        use std::os::unix::fs::symlink;

        let base = scratch("link-depth");
        let root = base.join("store");
        let at_limit = "d/".repeat(MAX_LINK_DEPTH - 1);
        let past = "d/".repeat(MAX_LINK_DEPTH);
        std::fs::create_dir_all(root.join(&past)).expect("directories");
        std::fs::create_dir_all(base.join("shared")).expect("a directory");
        symlink(base.join("shared"), root.join(&at_limit).join("link")).expect("a link");

        let dir = DirectoryObjects::new(&root);
        assert_eq!(
            dir.list_children(&at_limit).expect("lists"),
            [format!("{at_limit}d/"), format!("{at_limit}link/")]
        );

        symlink(base.join("shared"), root.join(&past).join("link")).expect("a link");
        let err = dir.list_children(&past).expect_err("too far down");
        assert!(
            err.to_string().contains(&format!(
                "\"{past}link\" is a linked directory more than 128"
            )),
            "{err}"
        );
        assert!(dir.list("").is_err(), "and `list` says so too");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// `list` keeps its place in the heap, so a deep tree does not need a
    /// stack as deep (#2480). The stack here is far too small for one frame
    /// per level.
    #[cfg(unix)]
    #[test]
    fn listing_a_deep_tree_does_not_recurse() {
        let root = scratch("deep");
        let key = format!("{}leaf", "d/".repeat(1000));
        std::fs::create_dir_all(root.join(&key).parent().expect("a parent")).expect("directories");
        std::fs::write(root.join(&key), b"x").expect("a file");

        let dir = DirectoryObjects::new(root.clone());
        let listed = std::thread::Builder::new()
            .stack_size(96 * 1024)
            .spawn(move || dir.list("").expect("lists"))
            .expect("a thread")
            .join()
            .expect("no overflow");
        assert_eq!(listed, [key]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A shard's size and a range of it come from the file's metadata and one
    /// seek, and agree with reading it whole (#1123); an escaping or absent
    /// key has no size and no bytes, and a range past the end is refused.
    #[test]
    fn a_range_of_a_file_is_read_without_the_rest_of_it() {
        let dir =
            DirectoryObjects::new("../fieldglass-zarr/tests/fixtures/windows/window_sharded_v3");
        let key = "t2m/c/0/0/0";
        let whole = dir.get(key).expect("reads").expect("present").into_owned();
        assert_eq!(
            dir.object_size(key).expect("stats"),
            Some(whole.len() as u64)
        );
        let tail = dir
            .get_range(key, ByteRange::new(whole.len() as u64 - 100, 100))
            .expect("reads")
            .expect("present");
        assert_eq!(&*tail, &whole[whole.len() - 100..]);
        assert!(
            dir.get_range(key, ByteRange::new(whole.len() as u64 - 1, 2))
                .is_err()
        );
        assert!(dir.get_range(key, ByteRange::new(u64::MAX, 2)).is_err());
        assert_eq!(dir.object_size("t2m/c/9/9/9").expect("stats"), None);
        assert_eq!(dir.object_size("../zarr.json").expect("refused"), None);
        assert!(
            dir.get_range("t2m/c/9/9/9", ByteRange::new(0, 1))
                .expect("absent")
                .is_none()
        );
    }
}

#[cfg(test)]
mod opens_a_store_tests {
    use super::*;
    use fieldglass::Session;

    /// A directory opens as a session, and reads the values the store holds.
    ///
    /// The claim that matters: `Session::open_store` over this source needs no
    /// change to the walker or the decoder, which is what ADR-0010 means by a
    /// store being an IO shape rather than a format. `cf_v3` is used because it
    /// carries CF attributes, so a variable comes back in physical units — the
    /// whole path, not just the key lookup.
    #[test]
    fn a_directory_opens_as_a_session_and_lists_its_variables() {
        let root = PathBuf::from("../fieldglass-zarr/tests/fixtures/stores/cf_v3");
        assert!(is_store_root(&root), "the fixture is a store");

        let session = Session::open_store(DirectoryObjects::new(&root)).expect("opens");
        assert_eq!(session.format(), fieldglass::SourceFormat::Zarr);
        assert_eq!(session.addressing(), fieldglass::Addressing::Variables);
        assert!(session.left_out().is_empty(), "{:?}", session.left_out());

        let variables = session.variables();
        assert!(!variables.is_empty(), "the store lists variables");
        let t = variables
            .iter()
            .find(|v| v.name == "t")
            .expect("the packed variable");

        // And a slice decodes, through the same call a NetCDF file takes.
        let field = session
            .decode_slice(
                t.index,
                t.detected_y_dim.expect("a latitude axis"),
                t.detected_x_dim.expect("a longitude axis"),
                &fieldglass::Selection::new(),
                &Default::default(),
            )
            .expect("decodes");
        assert_eq!((field.ni, field.nj), (4, 3));
        assert!(
            field.stats.valid_count > 0,
            "the slice holds values: {:?}",
            field.stats
        );
    }

    /// A directory with nothing Zarr in it is refused, and the message says so.
    ///
    /// The acceptance criterion behind "reports that plainly rather than opening
    /// an empty editor": the host checks `is_store_root` first, and the walker
    /// refuses too, so a user who picks the wrong folder learns why.
    #[test]
    fn a_directory_that_is_not_a_store_is_refused_plainly() {
        let root = PathBuf::from("../fieldglass-zarr/tests/fixtures");
        assert!(!is_store_root(&root));

        let err = Session::open_store(DirectoryObjects::new(&root)).expect_err("not a store");
        let message = err.message();
        assert!(
            message.contains("zarr.json") || message.contains(".zgroup"),
            "the refusal should name what it looked for: {message}"
        );
    }
}
