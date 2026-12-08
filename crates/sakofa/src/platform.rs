//! Host-platform differences (Linux and macOS are native; everything else delegates to cargo).

/// True for Apple hosts (decided from rustc's host triple, so Rosetta etc. are handled).
pub fn is_apple(host: &str) -> bool {
    host.contains("-apple-")
}

/// Extension of dynamic libraries (proc-macros, cdylibs).
pub fn dylib_ext(host: &str) -> &'static str {
    if is_apple(host) { "dylib" } else { "so" }
}

/// Env var cargo uses to make dylibs findable when running binaries.
pub fn dylib_path_var(host: &str) -> &'static str {
    if is_apple(host) { "DYLD_FALLBACK_LIBRARY_PATH" } else { "LD_LIBRARY_PATH" }
}

/// Entries cargo appends to DYLD_FALLBACK_LIBRARY_PATH (dyld's own defaults, which setting
/// the variable would otherwise disable).
pub fn dylib_path_defaults(host: &str) -> Vec<String> {
    if is_apple(host) {
        let home = crate::util::home();
        vec![home.join("lib").to_string_lossy().into_owned(), "/usr/local/lib".into(), "/usr/lib".into()]
    } else {
        vec![]
    }
}

/// cargo's default `split-debuginfo` when the profile leaves it unset and debuginfo is on.
pub fn default_split_debuginfo(host: &str) -> Option<&'static str> {
    if is_apple(host) { Some("unpacked") } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_tables() {
        assert_eq!(dylib_ext("aarch64-apple-darwin"), "dylib");
        assert_eq!(dylib_ext("x86_64-unknown-linux-gnu"), "so");
        assert_eq!(dylib_path_var("x86_64-apple-darwin"), "DYLD_FALLBACK_LIBRARY_PATH");
        assert_eq!(default_split_debuginfo("x86_64-unknown-linux-gnu"), None);
    }
}
