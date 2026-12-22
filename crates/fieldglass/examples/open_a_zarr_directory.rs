//! Open a Zarr store from a directory.
//!
//! A Zarr store is a folder of small files: a few documents that describe the
//! arrays, and one file per chunk of values. The library never reads the disk
//! for you, so this example reads every file in the folder into memory and
//! hands that over, then lists the variables and reads one.
//!
//!     cargo run -p fieldglass --example open_a_zarr_directory
//!
//! To open your own store, name its folder:
//!
//!     FIELDGLASS_STORE=path/to/store.zarr cargo run -p fieldglass --example open_a_zarr_directory
//!
//! This loads the whole store into memory, so it suits small ones. A host that
//! reads a large or remote store fetches only the objects a read asks for.

use std::{
    error::Error,
    fs,
    path::{Path, PathBuf},
};

use fieldglass::Selection;
use fieldglass::{DecodeOptions, MemoryObjects, Session};

// A small real store (a 4 by 6 array of 32-bit floats), committed in the
// repository.
const TEST_STORE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../fieldglass-zarr/tests/fixtures/v3_bytes"
);

/// Reads every file under `dir` into `objects`, keyed by its path from the
/// store's root with `/` separators, as Zarr names its objects.
fn read_dir(root: &Path, dir: &Path, objects: &mut MemoryObjects) -> Result<(), Box<dyn Error>> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            read_dir(root, &path, objects)?;
        } else {
            let key = path
                .strip_prefix(root)?
                .components()
                .map(|part| part.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            objects.insert(key, fs::read(&path)?);
        }
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let root = PathBuf::from(std::env::var("FIELDGLASS_STORE").unwrap_or(TEST_STORE.into()));
    let mut objects = MemoryObjects::new();
    read_dir(&root, &root, &mut objects)?;

    // A store whose root is itself an array has no name inside it, so give it
    // the folder's.
    let folder = root
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let session = Session::open_store_named(objects, &folder)?;

    let variables = session.variables();
    for variable in &variables {
        let axes: Vec<String> = variable
            .dims
            .iter()
            .map(|dim| format!("{} ({})", dim.name, dim.length))
            .collect();
        println!("{}: over {}", variable.name, axes.join(", "));
    }

    // Read the first variable's first plane, along its default two axes, every
    // other axis held at its first step. A selection names each held axis by
    // its name, as `Selection::new().with_index("time", 0)` does; this one is
    // built from a list of one index per axis, since the axes are not known
    // here.
    let Some(first) = variables.first() else {
        println!("The store holds no readable variables.");
        return Ok(());
    };
    let slice = Selection::from_indices(
        &first.dims,
        &[first.default_y_dim, first.default_x_dim],
        &vec![0; first.dims.len()],
    )?;
    let field = session.decode_slice(
        first.index,
        first.default_y_dim,
        first.default_x_dim,
        &slice,
        &DecodeOptions::default(),
    )?;
    println!(
        "{}: {} values, from {:?} to {:?}",
        first.name, field.stats.valid_count, field.stats.min, field.stats.max
    );
    Ok(())
}
