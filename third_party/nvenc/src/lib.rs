#![doc = include_str!("../README.md")]

use std::{mem::MaybeUninit, sync::OnceLock};

use libloading::Library;

use crate::sys::{
    function_table::NVencFunctionList,
    result::{NVencError, NVencResult},
    version::NVENC_API_LIST_VERSION,
};

mod safe;
pub use safe::*;
/// Contains the original C Types, functions, enums, and constants
pub mod sys;

#[cfg(all(target_arch = "x86_64", target_os = "windows"))]
pub const NVENC_DLL: &str = "nvEncodeAPI64.dll";
#[cfg(all(target_arch = "x86", target_os = "windows"))]
pub const NVENC_DLL: &str = "nvEncodeAPI.dll";

#[cfg(target_os = "linux")]
/// Platform specific DLL name, `libnvidia-encode.so.1` on Linux, `nvEncodeAPI64.dll` on Windows
pub const NVENC_DLL: &str = "libnvidia-encode.so.1";

#[cfg(all(target_arch = "x86", windows))]
#[macro_export]
macro_rules! stdcall {
        (fn $args:tt $(-> $ret:tt)?) => { unsafe extern "stdcall" fn $args $(-> $ret)? };
}

#[doc(hidden)]
#[cfg(not(all(target_arch = "x86", windows)))]
#[macro_export]
macro_rules! stdcall {
        (fn $args:tt $(-> $ret:ty)?) => { unsafe extern "C" fn $args $(-> $ret)? };
}

pub(crate) static LIBRARY: OnceLock<NVENCLibrary> = OnceLock::new();

/// Struct containing the library handle, init and get_max_version number functions
pub struct NVENCLibrary {
    #[allow(unused)]
    // Lib must stay alive for nvenc to be used
    lib: Library,
    init: stdcall!(fn(list: *mut MaybeUninit<NVencFunctionList>) -> NVencResult),
    get_max_version: stdcall!(fn(version: *mut u32) -> NVencResult),
}

impl From<libloading::Error> for NVencError {
    fn from(_: libloading::Error) -> Self {
        NVencError::LibraryLoad
    }
}

/// Loads and resolves one NVENC library by name.
///
/// Split out of [`nvenc_init`] so a test can exercise the failure path with a
/// library name that does not exist. The process-wide [`LIBRARY`] is only
/// updated by `nvenc_init`.
fn load_library(name: &str) -> Result<NVENCLibrary, libloading::Error> {
    // SAFETY: `Library::new` runs the platform loader. The resulting handle is
    // kept alive by `NVENCLibrary` for as long as any function pointer taken
    // from it is used.
    let lib = unsafe { Library::new(name) }?;
    // SAFETY: both symbols have the `stdcall!` signature the NVENC API
    // documents, and the library handle outlives the copied function pointers.
    let init: stdcall!(fn(function_list: *mut MaybeUninit<NVencFunctionList>) -> NVencResult) =
        *unsafe { lib.get(b"NvEncodeAPICreateInstance") }?;
    // SAFETY: as above for `NvEncodeAPIGetMaxSupportedVersion`.
    let get_max_version: stdcall!(fn(version: *mut u32) -> NVencResult) =
        *unsafe { lib.get(b"NvEncodeAPIGetMaxSupportedVersion") }?;
    Ok(NVENCLibrary {
        lib,
        init,
        get_max_version,
    })
}

/// Attempt to init NVENC, returns an error if the library or loading functions cannot be found
pub fn nvenc_init() -> Result<&'static NVENCLibrary, libloading::Error> {
    if let Some(lib) = LIBRARY.get() {
        return Ok(lib);
    }
    let loaded = load_library(NVENC_DLL)?;
    Ok(LIBRARY.get_or_init(|| loaded))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RUST-02: a missing `nvEncodeAPI64.dll` must surface as an `Err`, not a
    /// panic (which aborts in release builds). This uses the same loader path
    /// as `nvenc_init` with a name that cannot resolve.
    #[test]
    fn missing_library_is_an_error_not_a_panic() {
        let error = match load_library("orchardpane-no-such-nvenc-library.dll") {
            Ok(_) => panic!("a nonexistent library must not load"),
            Err(error) => error,
        };
        assert_eq!(NVencError::from(error), NVencError::LibraryLoad);
    }
}

impl NVENCLibrary {
    /// Create a new instance of the NVencFunctionList,
    pub fn create_instance(&self) -> Result<NVencFunctionList, NVencError> {
        let mut list = MaybeUninit::zeroed();
        unsafe { *(list.as_mut_ptr() as *mut u32) = NVENC_API_LIST_VERSION };
        unsafe { (self.init)(&raw mut list) }.into_error()?;
        Ok(unsafe { list.assume_init() })
    }

    pub fn get_max_version(&self) -> Result<u32, NVencError> {
        let mut version = 0;
        unsafe { (self.get_max_version)(&raw mut version) }.into_error()?;
        let minor = version & 0x0F;
        let version = (version >> 4) | minor << 28;
        Ok(version)
    }
}
