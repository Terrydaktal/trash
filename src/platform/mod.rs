#[cfg(any(target_os = "linux", target_os = "android"))]
mod linux;

#[cfg(any(target_os = "linux", target_os = "android"))]
mod directory;

#[cfg(any(target_os = "linux", target_os = "android"))]
pub use linux::{MountTable, canonical_location_with_metadata, rename_noreplace_at};

#[cfg(any(target_os = "linux", target_os = "android"))]
pub use directory::{Directory, PathCString, current_dir_into};

#[cfg(not(any(target_os = "linux", target_os = "android")))]
compile_error!("trash supports Linux and Android only");
