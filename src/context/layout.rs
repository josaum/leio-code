//! Repository layout evidence shared by ordinary retrieval and budgeted reading.
use super::{benchmark_term, is_test_like_file_path};
use std::path::Path;

pub(super) fn is_test(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or("");
    let stem = name.split('.').next().unwrap_or("");
    is_test_like_file_path(path)
        || matches!(stem, "tests" | "test")
        || stem.ends_with("_test")
        || stem.ends_with("Test")
        || stem.ends_with("Tests")
        || path.starts_with("spec/")
        || path.contains("/spec/")
}

pub(super) fn stem(path: &str) -> &str {
    Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
}

pub(super) fn subject(path: &str) -> &str {
    let name = stem(path);
    name.strip_prefix("test_")
        .or_else(|| name.strip_suffix("_test"))
        .or_else(|| name.strip_suffix(".test"))
        .or_else(|| name.strip_suffix(".spec"))
        .or_else(|| name.strip_suffix("Test"))
        .unwrap_or(name)
        .trim_start_matches('_')
}

pub(super) fn named(s: &str) -> bool {
    s.len() >= 3
        && !matches!(
            s,
            "lib" | "mod" | "index" | "main" | "init__" | "tests" | "test"
        )
}

fn supporting_dir(part: &str) -> bool {
    matches!(
        part.trim_matches('_'),
        "example" | "examples" | "sample" | "samples" | "demo" | "demos" | "fixtures"
    ) || benchmark_term(part)
}

pub(super) fn supporting_file(path: &str) -> bool {
    path.rsplit_once('/')
        .is_some_and(|(dir, _)| dir.split('/').any(supporting_dir))
}

pub(super) fn wants_supporting_files(query: &str) -> bool {
    query
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| {
            let word = word.to_ascii_lowercase();
            supporting_dir(&word)
                || matches!(word.as_str(), "fixture" | "tutorial" | "doc" | "docs")
        })
}

fn module_parts(path: &str) -> impl Iterator<Item = &str> {
    let parent = path.rsplit_once('/').map_or("", |(dir, _)| dir);
    parent.split('/').filter(|dir| {
        !matches!(
            *dir,
            "" | "src" | "lib" | "main" | "test" | "tests" | "__tests__"
        )
    })
}

fn counterpart(a: &str, b: &str) -> bool {
    let (Some((left, ext)), Some((right, other))) = (a.rsplit_once('.'), b.rsplit_once('.')) else {
        return false;
    };
    if ext != other {
        return left == right
            && matches!(
                (ext, other),
                ("h" | "hh" | "hpp" | "hxx", "c" | "cc" | "cpp" | "cxx")
                    | ("c" | "cc" | "cpp" | "cxx", "h" | "hh" | "hpp" | "hxx")
            );
    }
    let (source, test) = match (is_test(a), is_test(b)) {
        (false, true) => (a, b),
        (true, false) => (b, a),
        _ => return false,
    };
    let base = stem(source).trim_start_matches('_');
    if !named(base) || !base.eq_ignore_ascii_case(subject(test)) {
        return false;
    }
    // A top-level tests directory can mirror a namespaced library. If
    // both paths name a module they must agree, including the package.
    module_parts(source).next().is_none()
        || module_parts(test).next().is_none()
        || module_parts(source).eq(module_parts(test))
}

/// Require an unambiguous match in both directions. For example, a
/// single test_user.py cannot decide between two packages with user.py.
pub(super) fn unique_partner(paths: &[&str], i: usize) -> Option<usize> {
    let only = |seed: &str| {
        if supporting_file(seed) {
            return None;
        }
        let mut matches = paths
            .iter()
            .enumerate()
            .filter(|(_, path)| counterpart(seed, path) && !supporting_file(path));
        let (j, _) = matches.next()?;
        matches.next().is_none().then_some(j)
    };
    let j = only(paths[i])?;
    (only(paths[j]) == Some(i)).then_some(j)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_pairs_are_symmetric_and_require_matching_modules() {
        for (a, b) in [
            ("router.go", "router_test.go"),
            ("src/lib/table.py", "tests/test_table.py"),
            ("pkg/src/user.ts", "pkg/tests/user.spec.ts"),
            (
                "src/main/java/io/Parser.java",
                "src/test/java/io/ParserTest.java",
            ),
            ("src/context.cpp", "src/context.hpp"),
        ] {
            assert_eq!(unique_partner(&[a, b], 0), Some(1), "{a}");
            assert_eq!(unique_partner(&[a, b], 1), Some(0), "{b}");
        }
        for (a, b) in [
            ("pkg/src/user.ts", "other/tests/user.spec.ts"),
            ("src/user.ts", "tests/user.py"),
            ("src/index.ts", "tests/index.spec.ts"),
            ("src/table.cpp", "other/table.hpp"),
            ("tests/user.py", "tests/test_user.py"),
            ("examples/user.py", "test_user.py"),
        ] {
            assert_eq!(unique_partner(&[a, b], 0), None, "{a}");
        }
    }

    #[test]
    fn neither_side_of_an_ambiguous_match_is_promoted() {
        let paths = ["one/user.py", "two/user.py", "tests/test_user.py"];
        for i in 0..paths.len() {
            assert_eq!(unique_partner(&paths, i), None);
        }
    }

    #[test]
    fn sample_paths_and_intent_use_whole_components() {
        assert!(supporting_file("pkg/_examples/user.go"));
        assert!(supporting_file("benches/parser.rs"));
        assert!(!supporting_file("src/examples.rs"));
        assert!(!supporting_file("src/sample_data/users.go"));
        assert!(wants_supporting_files("Show the EXAMPLES for a table"));
        assert!(!wants_supporting_files("find table implementations"));
    }
}
