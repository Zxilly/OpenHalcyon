//! Production health and energy writes must say how the client learns of them.
//!
//! Every write outside `ecs/actors.rs` goes through a `set_*_accounted` helper
//! with a `SilentVitalsReason`, or through a helper that emits its own event.

use std::fs;
use std::path::{Path, PathBuf};

const RAW_VITALS_CALLS: [&str; 4] = [".set_hp(", ".set_energy(", ".set_vitals(", ".vitals_mut("];
const TEST_ATTRIBUTE: &str = "#[cfg(test)]";
/// The only file allowed to touch the vitals component directly.
const VITALS_OWNER: &str = "ecs/actors.rs";

#[derive(Debug, PartialEq, Eq)]
struct Violation {
    line: usize,
    text: String,
}

/// Source with comments and string contents blanked, keeping every newline.
fn blank_non_code(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = bytes.to_vec();
    let mut at = 0;
    let blank = |out: &mut Vec<u8>, from: usize, to: usize| {
        for byte in &mut out[from..to] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    };
    while at < bytes.len() {
        let rest = &source.as_bytes()[at..];
        let end = if rest.starts_with(b"//") {
            rest.iter()
                .position(|byte| *byte == b'\n')
                .map_or(bytes.len(), |n| at + n)
        } else if rest.starts_with(b"/*") {
            let mut end = at + 2;
            let mut depth = 1_u32;
            while end + 1 < bytes.len() && depth > 0 {
                if &bytes[end..end + 2] == b"/*" {
                    depth += 1;
                    end += 2;
                } else if &bytes[end..end + 2] == b"*/" {
                    depth -= 1;
                    end += 2;
                } else {
                    end += 1;
                }
            }
            if depth > 0 { bytes.len() } else { end }
        } else if rest[0] == b'r'
            && let Some(hashes) = rest[1..].iter().position(|&b| b != b'#')
            && rest.get(1 + hashes) == Some(&b'"')
        {
            let mut end = at + 2 + hashes;
            while end < bytes.len() {
                if bytes[end] == b'"'
                    && bytes[end + 1..].len() >= hashes
                    && bytes[end + 1..end + 1 + hashes].iter().all(|&b| b == b'#')
                {
                    end += 1 + hashes;
                    break;
                }
                end += 1;
            }
            end.min(bytes.len())
        } else if rest[0] == b'"' {
            let mut end = at + 1;
            while end < bytes.len() && bytes[end] != b'"' {
                end += if bytes[end] == 92 { 2 } else { 1 };
            }
            (end + 1).min(bytes.len())
        } else if rest.starts_with(b"b'\"'")
            || rest.starts_with(b"b'{'")
            || rest.starts_with(b"b'}'")
        {
            at + 4
        } else if rest.starts_with(b"'\"'") || rest.starts_with(b"'{'") || rest.starts_with(b"'}'")
        {
            at + 3
        } else {
            at += 1;
            continue;
        };
        blank(&mut out, at, end);
        at = end;
    }
    String::from_utf8(out).expect("blanking only writes ASCII spaces")
}

/// Drop each `#[cfg(test)]` item and collect the out-of-line modules it names.
fn strip_test_items(code: &str) -> (String, Vec<String>) {
    let mut out = code.as_bytes().to_vec();
    let mut modules = Vec::new();
    let mut from = 0;
    while let Some(found) = code[from..].find(TEST_ATTRIBUTE) {
        let start = from + found;
        let body = start + TEST_ATTRIBUTE.len();
        let mut depth = 0_i32;
        let mut end = code.len();
        for (offset, byte) in code[body..].bytes().enumerate() {
            match byte {
                b'{' | b'(' | b'[' => depth += 1,
                b'}' | b')' | b']' => depth -= 1,
                _ => {}
            }
            if depth == 0 && (byte == b'}' || byte == b';') {
                end = body + offset + 1;
                break;
            }
        }
        let item = code[body..end].trim();
        if let Some((_, name)) = item
            .strip_suffix(';')
            .and_then(|item| item.rsplit_once("mod "))
        {
            modules.push(name.trim().to_owned());
        }
        for byte in &mut out[start..end] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
        from = end;
    }
    (
        String::from_utf8(out).expect("blanking keeps UTF-8 items whole"),
        modules,
    )
}

fn violations(source: &str) -> Vec<Violation> {
    let (code, _) = strip_test_items(&blank_non_code(source));
    code.lines()
        .enumerate()
        .filter(|(_, line)| RAW_VITALS_CALLS.iter().any(|call| line.contains(call)))
        .map(|(index, line)| Violation {
            line: index + 1,
            text: line.trim().to_owned(),
        })
        .collect()
}

fn rust_files(directory: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(directory).expect("source directory is readable") {
        let path = entry.expect("directory entry is readable").path();
        if path.is_dir() {
            rust_files(&path, files);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
}

/// Where `mod name;` inside `file` puts its source: a file or a directory.
fn module_paths(file: &Path, name: &str) -> [PathBuf; 2] {
    let stem = file
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default();
    let parent = file.parent().expect("source file has a directory");
    let base = if matches!(stem, "mod" | "lib" | "main") {
        parent.join(name)
    } else {
        parent.join(stem).join(name)
    };
    [base.with_extension("rs"), base]
}

fn is_test_path(relative: &str) -> bool {
    relative
        .split('/')
        .any(|part| part == "tests" || part == "tests.rs" || part.ends_with("_tests.rs"))
}

#[test]
fn production_vitals_writes_are_accounted() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&root, &mut files);
    files.sort();
    let sources: Vec<(PathBuf, String)> = files
        .into_iter()
        .map(|file| {
            let source = fs::read_to_string(&file).expect("source file is UTF-8");
            (file, source)
        })
        .collect();
    let test_modules: Vec<PathBuf> = sources
        .iter()
        .flat_map(|(file, source)| {
            let (_, modules) = strip_test_items(&blank_non_code(source));
            modules
                .into_iter()
                .flat_map(|name| module_paths(file, &name))
                .collect::<Vec<_>>()
        })
        .collect();

    let mut scanned = 0;
    let mut report = Vec::new();
    for (file, source) in &sources {
        let relative = file.strip_prefix(&root).expect("file is under src");
        let relative = relative
            .to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/");
        if relative == VITALS_OWNER
            || is_test_path(&relative)
            || test_modules.iter().any(|module| file.starts_with(module))
        {
            continue;
        }
        scanned += 1;
        for violation in violations(source) {
            report.push(format!(
                "crates/sim/src/{relative}:{}: {}",
                violation.line, violation.text
            ));
        }
    }
    assert!(scanned > 50, "only {scanned} production files were scanned");
    assert!(
        report.is_empty(),
        "raw vitals writes in production code; use a set_*_accounted helper with a \
         SilentVitalsReason, or a helper that emits its event:\n{}",
        report.join("\n")
    );
}

#[test]
fn the_scan_reports_raw_writes_and_ignores_accounted_ones() {
    let source = "fn a() {\n    room.entities.set_hp(0, 1.);\n    actors\n        .set_energy(0, 1.);\n    actors.set_hp_accounted(0, 1., reason);\n}\n";
    let lines: Vec<usize> = violations(source).iter().map(|found| found.line).collect();
    assert_eq!(lines, [2, 4]);
}

#[test]
fn the_scan_ignores_tests_comments_and_strings_but_not_code_after_them() {
    let source = "// a.set_hp(0, 1.)\nconst A: &str = \".set_vitals(\";\n#[cfg(test)]\nmod tests {\n    fn b() { a.set_hp(0, 1.); }\n}\nfn c() { a.set_vitals(0, v); }\n";
    let lines: Vec<usize> = violations(source).iter().map(|found| found.line).collect();
    assert_eq!(lines, [7]);
}
