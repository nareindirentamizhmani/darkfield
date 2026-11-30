//! Locations of the real-data test inputs. Not part of the engine: used only by the `realdata_*` and `oracle_*` tests.
//! Set `DARKFIELD_DATA` to the folder that holds the Rosette and M101 frames. The default is the gitignored `testdata/`
//! folder in the repo, which is empty on a fresh clone. Tests that find no data skip themselves.
use std::path::PathBuf;

/// Root folder for the real-data inputs (`DARKFIELD_DATA`, default `<repo>/testdata`).
pub fn root() -> PathBuf {
    std::env::var_os("DARKFIELD_DATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata"))
}

/// `root()/<sub>`: a folder or file under the data root.
pub fn path(sub: &str) -> PathBuf {
    root().join(sub)
}
