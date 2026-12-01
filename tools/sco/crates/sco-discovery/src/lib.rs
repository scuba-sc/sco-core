// SPDX-License-Identifier: GPL-3.0-only
//! In-process SDK catalogue discovery, shared by the embedded and disk-backed servers.
#![forbid(unsafe_code)]

pub mod catalogue;
pub mod core;
pub mod registry;
pub mod tools;

#[cfg(test)]
mod tests {
    use super::core::{
        read_recorded_example, read_recorded_example_bytes, DiskRoot, MemoryRoot, RootFs,
        MAX_EXAMPLE,
    };
    use std::error::Error;
    use std::fs;

    #[test]
    fn disk_and_embedded_archives_return_the_same_source_and_file_errors(
    ) -> Result<(), Box<dyn Error>> {
        let temp = tempfile::tempdir()?;
        fs::create_dir(temp.path().join("examples"))?;
        fs::write(temp.path().join("examples").join("sample.c"), b"a\r\nb\rc")?;
        let disk = DiskRoot::new(temp.path())?;
        let memory = MemoryRoot::new(&[("examples/sample.c", b"a\r\nb\rc")]);
        let path = ["sdk", "examples", "sample.c"];
        for root in [&disk as &dyn RootFs, &memory] {
            assert_eq!(
                read_recorded_example_bytes(root, &path, 6)?.as_ref(),
                b"a\r\nb\rc"
            );
            assert_eq!(read_recorded_example(root, &path, 6)?, "a\nb\nc");
            // Both fixtures contain six bytes; five must fail the size gate before UTF-8 decoding.
            let oversized = read_recorded_example(root, &path, 5).unwrap_err();
            assert_eq!(oversized.python_class(), "ToolError");
            assert_eq!(oversized.to_string(), "Example exceeds 0 KiB");
            assert!(read_recorded_example(root, &["missing"], MAX_EXAMPLE)
                .is_err_and(|e| e.is_not_found()));
        }
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn contained_junctions_are_not_mistaken_for_directory_symlinks() -> Result<(), Box<dyn Error>> {
        let temp = tempfile::tempdir()?;
        let base = temp.path().join("checkout");
        let samples = base.join("samples");
        fs::create_dir_all(&samples)?;
        fs::write(samples.join("demo.c"), b"demo")?;
        let root = DiskRoot::new(&base)?;
        let alias = base.join("alias");
        junction::create(&samples, &alias)?;
        assert_eq!(
            read_recorded_example(&root, &["alias", "demo.c"], MAX_EXAMPLE)?,
            "demo"
        );
        junction::delete(alias)?;

        let external = temp.path().join("outside");
        fs::create_dir(&external)?;
        let other = base.join("other");
        junction::create(&external, &other)?;
        // Containment precedes stat, including when the leaf does not exist.
        let error = read_recorded_example(&root, &["other", "missing"], MAX_EXAMPLE).unwrap_err();
        assert_eq!(error.to_string(), "Example escapes repository root");
        junction::delete(other)?;
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_directory_entries_remain_addressable_after_listing() -> Result<(), Box<dyn Error>> {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        let temp = tempfile::tempdir()?;
        let name = OsString::from_vec(vec![b'x', 0xff]);
        fs::write(temp.path().join(name), b"found")?;
        let root = DiskRoot::new(temp.path())?;
        let names = root.list_directory(&[])?;
        assert_eq!(names, ["x\u{10fcff}"]);
        assert_eq!(
            read_recorded_example(&root, &[&names[0]], MAX_EXAMPLE)?,
            "found"
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn the_operator_root_may_be_linked_but_a_recorded_component_may_not(
    ) -> Result<(), Box<dyn Error>> {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir()?;
        let real = temp.path().join("real");
        fs::create_dir(&real)?;
        fs::write(real.join("sample.c"), b"sample")?;
        let linked = temp.path().join("link");
        symlink(&real, &linked)?;
        let root = DiskRoot::new(&linked)?;
        assert_eq!(
            read_recorded_example(&root, &["sample.c"], MAX_EXAMPLE)?,
            "sample"
        );
        symlink("absent", real.join("sdk"))?;
        // A dangling sdk entry is still present: never fall through to sample.c.
        let refused = read_recorded_example(&root, &["sdk", "sample.c"], MAX_EXAMPLE).unwrap_err();
        assert_eq!(refused.to_string(), "Symlink example paths are refused");
        Ok(())
    }
}
