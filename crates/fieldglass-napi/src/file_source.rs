//! A file on disk as a `ByteSource`, read by range (#1987, ADR-0005).
//!
//! Every other file this addon opens is one the extension hands over as a
//! `Buffer`. A grid file is different: the extension looks through the
//! files beside an ICON field for its CLAT and CLON, and most of what it
//! looks at is not them. Through this source the session reads a file's
//! headers and refuses it there, and reads a coordinate's values only from
//! the file that has them. An ICON grid NetCDF file (342 MB to 1.86 GB) is
//! read the same way: its header, then `clat` and `clon`, never the whole
//! file (planned/04-hosts.md, "An ICON grid the file doesn't carry").

use std::borrow::Cow;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use fieldglass::{ByteRange, ByteSource, FieldglassError};

/// A file, opened once and read by range.
///
/// Its size is taken when it is opened, and no read runs past it, so a file
/// that grows while it is read is read as it was; one that shrinks fails the
/// read that runs past its new end.
pub(crate) struct FileSource {
    /// Behind a lock because a read seeks: two reads at once would race for
    /// the file's one position.
    file: Mutex<File>,
    size: u64,
    /// How many more bytes may be read, when the caller set a limit: the
    /// extension's folder scan does, so a file beside a field that is
    /// mostly something else costs a bounded read (see `with_read_limit`).
    left: Option<Mutex<u64>>,
}

impl FileSource {
    /// This source, refusing any read once `limit` bytes in all have been
    /// read. A GRIB2 file's message search reads everything between its
    /// messages, so a CLAT followed by 2 GiB of other bytes is otherwise read
    /// to its end (4 s on the extension host's thread, #1987).
    pub(crate) fn with_read_limit(mut self, limit: u64) -> Self {
        self.left = Some(Mutex::new(limit));
        self
    }

    /// Open the file at `path`. A folder, or anything else that is not a
    /// plain file, is refused rather than read: asked before it is opened,
    /// since opening a named pipe waits for a writer that may never come.
    pub(crate) fn open(path: &Path) -> Result<Self, FieldglassError> {
        let not_a_file = || {
            FieldglassError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("{} is not a file", path.display()),
            ))
        };
        if !std::fs::metadata(path)
            .map_err(FieldglassError::Io)?
            .is_file()
        {
            return Err(not_a_file());
        }
        let file = open_without_waiting(path).map_err(FieldglassError::Io)?;
        // Asked again of what was opened, in case the path changed between.
        let metadata = file.metadata().map_err(FieldglassError::Io)?;
        if !metadata.is_file() {
            return Err(not_a_file());
        }
        Ok(Self {
            file: Mutex::new(file),
            size: metadata.len(),
            left: None,
        })
    }
}

/// Open `path` to read. On unix it is opened with `O_NONBLOCK`, so a named
/// pipe swapped in after the check before it opens at once rather than
/// waiting for a writer, and is then refused by the check of what was
/// opened. A plain file reads as it would without the flag.
#[cfg(unix)]
fn open_without_waiting(path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
}

/// Open `path` to read. Elsewhere nothing a folder lists waits when opened.
#[cfg(not(unix))]
fn open_without_waiting(path: &Path) -> std::io::Result<File> {
    File::open(path)
}

impl ByteSource for FileSource {
    fn size(&self) -> u64 {
        self.size
    }

    fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
        let past = || {
            FieldglassError::Parse(format!(
                "byte range [{}, +{}) exceeds source size {}",
                range.start, range.len, self.size
            ))
        };
        let end = range.end().ok_or_else(past)?;
        if end > self.size {
            return Err(past());
        }
        if let Some(left) = &self.left {
            let mut left = left.lock().unwrap_or_else(PoisonError::into_inner);
            *left = left.checked_sub(range.len).ok_or_else(|| {
                FieldglassError::Io(std::io::Error::other(
                    "read as much of the file as a look for coordinates may, and found \
                     none it could use",
                ))
            })?;
        }
        // Under the size checked above, which a file of this size fits in
        // memory for, or the allocation below fails as an error.
        let len = usize::try_from(range.len).map_err(|_| past())?;
        let mut out = Vec::new();
        out.try_reserve_exact(len).map_err(|e| {
            FieldglassError::Io(std::io::Error::new(std::io::ErrorKind::OutOfMemory, e))
        })?;
        out.resize(len, 0);
        let mut file = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        file.seek(SeekFrom::Start(range.start))
            .and_then(|_| file.read_exact(&mut out))
            .map_err(FieldglassError::Io)?;
        Ok(Cow::Owned(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// A file source that counts the bytes it is asked for.
    struct Counted(FileSource, Arc<AtomicU64>);

    impl ByteSource for Counted {
        fn size(&self) -> u64 {
            self.0.size()
        }

        fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
            self.1.fetch_add(range.len, Ordering::Relaxed);
            self.0.read(range)
        }
    }

    fn fixture(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../fieldglass-grib2/tests/fixtures")
            .join(name)
    }

    fn icon_field() -> fieldglass::Session {
        fieldglass::Session::open(std::fs::read(fixture("icon_d2_t_2m.grib2")).expect("fixture"))
            .expect("opens")
    }

    /// A file beside the field that holds no coordinates for it is refused
    /// from its headers: its data section is never read.
    #[test]
    fn a_file_without_coordinates_is_refused_from_its_headers() {
        let path = fixture("icon_d2_t_2m.grib2");
        let read = Arc::new(AtomicU64::new(0));
        let source = Counted(FileSource::open(&path).expect("opens"), Arc::clone(&read));
        let size = source.size();
        let err = icon_field()
            .attach_grid_source(source)
            .expect_err("a field is no coordinate");
        assert_eq!(err.code(), "invalid_option", "{}", err.message());
        let read = read.load(Ordering::Relaxed);
        assert!(
            read * 20 < size,
            "read {read} of {size} bytes to refuse a file with no CLAT or CLON"
        );
    }

    /// The CLAT the field needs is read and kept, the same as from its
    /// bytes.
    #[test]
    fn a_file_with_coordinates_attaches_as_its_bytes_do() {
        let mut session = icon_field();
        session
            .attach_grid_source(FileSource::open(&fixture("icon_d2_clat.grib2")).expect("opens"))
            .expect("CLAT");
        session
            .attach_grid_source(FileSource::open(&fixture("icon_d2_clon.grib2")).expect("opens"))
            .expect("CLON");
        assert_eq!(
            session.message(0).expect("message").placement,
            fieldglass::Placement::Placed
        );
    }

    /// A CLAT followed by many bytes that are no message is read to its end
    /// when nothing limits the read, and refused once the limit is reached
    /// when something does; under a limit it fits in, it attaches.
    #[test]
    fn a_read_limit_stops_a_long_search() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("clat_and_tail.grib2");
        let mut bytes = std::fs::read(fixture("icon_d2_clat.grib2")).expect("fixture");
        let clat = bytes.len() as u64;
        bytes.resize(bytes.len() + (8 << 20), 0);
        std::fs::write(&path, &bytes).expect("written");
        let open = || FileSource::open(&path).expect("opens");
        let limited = icon_field().attach_grid_source(open().with_read_limit(2 * clat));
        let roomy = icon_field().attach_grid_source(open().with_read_limit(64 << 20));
        let unlimited = icon_field().attach_grid_source(open());
        dir.close().expect("cleaned up");
        assert!(limited.is_err(), "stopped in the tail");
        roomy.expect("a limit it fits in");
        unlimited.expect("no limit");
    }

    /// `attachGridFile`'s read limit also bounds what the grid's coordinates
    /// are read into (#2206). ICON-D2's CLAT is a 586 kB file, which an 8 MiB
    /// read limit lets through, but its 542,040 points read into 8.7 MB
    /// with the CLON's: refused from its headers under that limit, and taken
    /// under the extension's 64 MiB or with none.
    #[test]
    fn a_read_limit_also_bounds_what_the_coordinates_are_read_into() {
        let field = || {
            crate::Handle::from_vec(std::fs::read(fixture("icon_d2_t_2m.grib2")).expect("fixture"))
                .expect("opens")
        };
        let clat = fixture("icon_d2_clat.grib2");
        match field().attach_grid_file(&clat, Some(8 << 20)) {
            Err(crate::RenderError::Api(e)) => {
                assert_eq!(e.code(), "decode", "{}", e.message());
                assert!(
                    e.message()
                        .contains("would be read into 8672640 bytes, 8 for each value of its"),
                    "{}",
                    e.message()
                );
            }
            other => panic!("expected the engine's refusal, got {other:?}"),
        }
        field()
            .attach_grid_file(&clat, Some(64 << 20))
            .expect("under the extension's limit");
        field()
            .attach_grid_file(&clat, None)
            .expect("with no limit");
    }

    /// What JavaScript passes as `readLimit` is read as a byte count, not
    /// wrapped to 32 bits (#2210). It sets both the read limit and the
    /// decoded-size limit, so each is checked: 2^32 once wrapped to 0 and
    /// refused every file, and 2^32 + 1 to 1.
    #[test]
    fn a_limit_past_four_gib_is_applied_as_given() {
        let field = || {
            crate::Handle::from_vec(std::fs::read(fixture("icon_d2_t_2m.grib2")).expect("fixture"))
                .expect("opens")
        };
        let clat = fixture("icon_d2_clat.grib2");
        for limit in [
            None,
            Some(64.0 * 1048576.0),
            Some(2f64.powi(32) - 1.0),
            Some(2f64.powi(32)),
            Some(2f64.powi(32) + 1.0),
            Some(8.0 * 2f64.powi(30)),
            Some(9_007_199_254_740_991.0),
        ] {
            field()
                .attach_grid_file_within(&clat, limit)
                .unwrap_or_else(|e| panic!("limit {limit:?}: {e:?}"));
        }
        // A small limit still bounds the decode, through the same path.
        match field().attach_grid_file_within(&clat, Some(8.0 * 1048576.0)) {
            Err(crate::RenderError::Api(e)) => {
                assert!(
                    e.message().contains("would be read into"),
                    "{}",
                    e.message()
                )
            }
            other => panic!("expected the decoded-size refusal, got {other:?}"),
        }
        // And a small read limit bounds the read, not the decode.
        assert!(
            field()
                .attach_grid_file_within(&clat, Some(1000.0))
                .is_err()
        );
    }

    /// A limit that is no byte count is refused, naming `readLimit`, and
    /// nothing is attached.
    #[test]
    fn a_limit_that_is_no_byte_count_is_refused() {
        let clat = fixture("icon_d2_clat.grib2");
        for limit in [
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            -1.0,
            1.5,
            0.5,
            9_007_199_254_740_992.0,
            1e300,
        ] {
            let mut field = crate::Handle::from_vec(
                std::fs::read(fixture("icon_d2_t_2m.grib2")).expect("fixture"),
            )
            .expect("opens");
            match field.attach_grid_file_within(&clat, Some(limit)) {
                Err(crate::RenderError::Api(e)) => {
                    assert_eq!(e.code(), "invalid_option", "{limit}: {}", e.message());
                    assert!(e.message().contains("`readLimit`"), "{}", e.message());
                }
                other => panic!("{limit}: expected a refusal, got {other:?}"),
            }
        }
        // Zero is a byte count: it refuses the read, as a decode error.
        match crate::Handle::from_vec(std::fs::read(fixture("icon_d2_t_2m.grib2")).expect("f"))
            .expect("opens")
            .attach_grid_file_within(&clat, Some(0.0))
        {
            Err(crate::RenderError::Api(e)) => assert_eq!(e.code(), "decode"),
            other => panic!("expected a decode refusal, got {other:?}"),
        }
    }

    /// A folder, a missing file and a read past the end are errors, not
    /// panics.
    #[test]
    fn what_is_no_readable_file_is_an_error() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        assert!(FileSource::open(dir).is_err(), "a folder");
        assert!(
            FileSource::open(&dir.join("no such file")).is_err(),
            "missing"
        );
        let source = FileSource::open(&fixture("icon_d2_clat.grib2")).expect("opens");
        let size = source.size();
        assert!(
            source.read(ByteRange::new(size - 1, 2)).is_err(),
            "past the end"
        );
        assert!(
            source.read(ByteRange::new(u64::MAX, 2)).is_err(),
            "overflow"
        );
        assert_eq!(
            source.read(ByteRange::new(0, 4)).expect("head").as_ref(),
            b"GRIB"
        );
    }

    /// A named pipe beside an ICON field is refused at once: opening one to
    /// read waits for a writer, which would hang the extension's folder scan.
    #[cfg(unix)]
    #[test]
    fn a_named_pipe_is_refused_and_never_waited_on() {
        let dir = tempfile::tempdir().expect("dir");
        let fifo = dir.path().join("pipe");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo runs");
        assert!(made.success(), "mkfifo");
        let refused = FileSource::open(&fifo);
        // A pipe swapped in after that check is opened without waiting, and
        // the check of what was opened sees it is no file.
        let opened = open_without_waiting(&fifo).and_then(|f| f.metadata());
        dir.close().expect("cleaned up");
        assert!(refused.is_err(), "a named pipe is no file");
        assert!(!opened.expect("opened at once").is_file());
    }
}
