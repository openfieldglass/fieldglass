//! Find a field by name instead of by position.
//!
//! A GRIB file is a list of fields, and a NetCDF file or Zarr store is a set of
//! named variables. This example asks for one by what it is called: the
//! messages a `grib_ls -w` style filter keeps, or the variable with that name.
//!
//!     cargo run -p fieldglass --example find_it_by_name
//!
//! To look in your own file, name it and what you want in the environment:
//!
//!     FIELDGLASS_FILE=forecast.grib2 FIELDGLASS_NAME=2t cargo run -p fieldglass --example find_it_by_name
//!
//! For a GRIB file the name is a parameter abbreviation such as `2t` or `TMP`.
//! For a NetCDF file or Zarr store it is a variable name, or the end of a
//! path-qualified one. The path and name come from the environment, not the
//! command line, as in `what_is_in_this_file`.

use std::error::Error;

use fieldglass::{Addressing, KeyCondition, MessageFilter, Session};

// A small file of several real fields, committed in the repository.
const TEST_FILE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/message_filter.grib2"
);

fn main() -> Result<(), Box<dyn Error>> {
    let path = std::env::var("FIELDGLASS_FILE").unwrap_or(TEST_FILE.into());
    let session = Session::open(std::fs::read(&path)?)?;

    match session.addressing() {
        Addressing::Messages => {
            // With no name given, use the abbreviation of the first field.
            let name = match std::env::var("FIELDGLASS_NAME") {
                Ok(name) => name,
                Err(_) => session
                    .message(0)?
                    .abbreviation
                    .ok_or("the first field has no abbreviation; set FIELDGLASS_NAME")?,
            };
            let mut filter = MessageFilter::default();
            filter.abbreviation = Some(KeyCondition::one_of([name.as_str()]));
            let found = session.find_messages(&filter)?;
            println!("{} field(s) named {name}:", found.len());
            for index in found {
                let message = session.message(index)?;
                println!(
                    "  field {index}: {} at {}",
                    message.units.as_deref().unwrap_or("no units"),
                    message.level.as_deref().unwrap_or("an unnamed level"),
                );
            }
        }
        _ => {
            let name = std::env::var("FIELDGLASS_NAME")
                .map_err(|_| "set FIELDGLASS_NAME to the variable you want")?;
            // Refused, with the candidates, when the name could mean several.
            let variable = session.variable(&name)?;
            println!(
                "{name} is variable {}, over {} axes",
                variable.index,
                variable.dims.len()
            );
        }
    }
    Ok(())
}
