//! Independently measured Git delta line coverage. Baselines belong to a flow, runs to a test attempt.
use git2::{DiffOptions, Repository};
use quick_xml::{events::Event, Reader};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

type Lines = BTreeMap<u32, u64>;
pub type ParsedCoverage = BTreeMap<String, Lines>;

#[derive(Debug, Clone)]
pub struct CoverageBaseline {
    pub repo_path: PathBuf,
    pub commit: String,
}

impl CoverageBaseline {
    pub fn repo_root(&self) -> &Path {
        &self.repo_path
    }
}

#[derive(Debug, Clone)]
pub struct CoverageRun {
    baseline_commit: String,
    repo_path: PathBuf,
    run_head: git2::Oid,
    started: SystemTime,
    sources: BTreeMap<PathBuf, Vec<u8>>,
    changed: BTreeMap<PathBuf, BTreeSet<u32>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UncoveredFile {
    pub path: String,
    pub lines: Vec<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CoverageMeasurement {
    pub baseline_commit: String,
    pub covered: usize,
    pub total: usize,
    pub changed_lines: usize,
    /// None means there are no executable changed lines, not a passing percentage.
    pub percentage: Option<f64>,
    pub uncovered: Vec<UncoveredFile>,
}

/// Capture once before work starts. Existing staged/unstaged changes are intentionally included
/// in the delta against this original commit, even if subsequent attempts create commits.
pub fn capture_baseline(repo_path: impl AsRef<Path>) -> Result<CoverageBaseline, String> {
    let repo = Repository::discover(repo_path)
        .map_err(|e| format!("Coverage requires a Git repository: {e}"))?;
    let workdir = repo
        .workdir()
        .ok_or("Coverage requires a non-bare worktree")?;
    let commit = repo
        .head()
        .and_then(|h| h.peel_to_commit())
        .map_err(|e| format!("Coverage requires an initial commit: {e}"))?
        .id()
        .to_string();
    Ok(CoverageBaseline {
        repo_path: workdir.canonicalize().map_err(|e| e.to_string())?,
        commit,
    })
}

/// Capture immediately before the command which actually generates the report.
pub fn capture_run(baseline: &CoverageBaseline) -> Result<CoverageRun, String> {
    let changed = changed_lines(baseline)?;
    let sources = snapshot_sources(baseline)?;
    let repo = Repository::open(&baseline.repo_path).map_err(|e| e.to_string())?;
    let run_head = repo
        .head()
        .and_then(|h| h.peel_to_commit())
        .map_err(|e| e.to_string())?
        .id();
    Ok(CoverageRun {
        baseline_commit: baseline.commit.clone(),
        repo_path: baseline.repo_path.clone(),
        run_head,
        started: SystemTime::now(),
        sources,
        changed,
    })
}

/// Only report execution counts are evidence. Report files must be created by the measured run.
/// Callers should also remove prior reports before running the command and require a successful exit.
pub fn measure(
    baseline: &CoverageBaseline,
    run: &CoverageRun,
    report_paths: &[PathBuf],
) -> Result<CoverageMeasurement, String> {
    if baseline.commit != run.baseline_commit || baseline.repo_path != run.repo_path {
        return Err("Coverage run does not belong to this baseline".into());
    }
    if report_paths.is_empty() {
        return Err("No coverage reports supplied".into());
    }
    let repo = Repository::open(&baseline.repo_path).map_err(|e| e.to_string())?;
    if repo
        .head()
        .and_then(|h| h.peel_to_commit())
        .map_err(|e| e.to_string())?
        .id()
        != run.run_head
    {
        return Err("Git HEAD changed during the coverage run".into());
    }
    if changed_lines(baseline)? != run.changed {
        return Err("Changed source delta no longer matches the measured run".into());
    }
    if snapshot_sources(baseline)? != run.sources {
        return Err("Source changed since coverage run started".into());
    }
    let mut mapped: BTreeMap<PathBuf, Lines> = BTreeMap::new();
    for report in report_paths {
        let report = if report.is_absolute() {
            report.clone()
        } else {
            baseline.repo_path.join(report)
        };
        let metadata = fs::metadata(&report)
            .map_err(|e| format!("Missing coverage report {}: {e}", report.display()))?;
        if !metadata.is_file() || metadata.len() > 64 * 1024 * 1024 {
            return Err("Coverage report is not a regular file or exceeds 64 MiB".into());
        }
        if metadata.modified().map_err(|e| e.to_string())? < run.started {
            return Err(format!("Stale coverage report: {}", report.display()));
        }
        let contents =
            fs::read_to_string(&report).map_err(|e| format!("Cannot read coverage report: {e}"))?;
        let (parsed, roots) = if contents
            .trim_start_matches('\u{feff}')
            .trim_start()
            .starts_with('<')
        {
            parse_cobertura_document(&contents)?
        } else {
            (parse_lcov(&contents)?, Vec::new())
        };
        for (name, lines) in parsed {
            if let Some(path) = map_source(&name, &roots, &report, baseline, &run.changed)? {
                let source = &run.sources[&path];
                let source_line_count = if source.is_empty() {
                    0
                } else {
                    source.iter().filter(|b| **b == b'\n').count()
                        + usize::from(source.last() != Some(&b'\n'))
                } as u32;
                if lines.keys().any(|line| *line > source_line_count) {
                    return Err(format!("Coverage line outside source: {name}"));
                }
                let dest = mapped.entry(path).or_default();
                for (line, hits) in lines {
                    dest.entry(line)
                        .and_modify(|count| *count = (*count).max(hits))
                        .or_insert(hits);
                }
            }
        }
    }
    let mut result = CoverageMeasurement {
        baseline_commit: baseline.commit.clone(),
        covered: 0,
        total: 0,
        changed_lines: run.changed.values().map(BTreeSet::len).sum(),
        percentage: None,
        uncovered: Vec::new(),
    };
    for (path, changed) in &run.changed {
        let lines = mapped.get(path).ok_or_else(|| {
            format!(
                "Changed source missing from coverage reports: {}",
                path.display()
            )
        })?;
        let mut uncovered = Vec::new();
        for line in changed {
            if let Some(hits) = lines.get(line) {
                result.total += 1;
                if *hits > 0 {
                    result.covered += 1;
                } else {
                    uncovered.push(*line);
                }
            }
        }
        if !uncovered.is_empty() {
            result.uncovered.push(UncoveredFile {
                path: path.to_string_lossy().replace('\\', "/"),
                lines: uncovered,
            });
        }
    }
    if result.total > 0 {
        result.percentage = Some(100.0 * result.covered as f64 / result.total as f64);
    }
    Ok(result)
}

fn is_source(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|x| x.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "rs" | "js"
            | "jsx"
            | "mjs"
            | "cjs"
            | "ts"
            | "tsx"
            | "mts"
            | "cts"
            | "svelte"
            | "vue"
            | "py"
            | "pyw"
            | "go"
            | "java"
            | "kt"
            | "kts"
            | "cs"
            | "fs"
            | "fsx"
            | "vb"
            | "c"
            | "h"
            | "cc"
            | "cpp"
            | "cxx"
            | "hpp"
            | "hh"
            | "m"
            | "mm"
            | "swift"
            | "rb"
            | "rake"
            | "php"
            | "phtml"
            | "scala"
            | "sc"
            | "clj"
            | "cljs"
            | "cljc"
            | "ex"
            | "exs"
            | "erl"
            | "hrl"
            | "hs"
            | "lhs"
            | "lua"
            | "pl"
            | "pm"
            | "r"
            | "dart"
            | "jl"
            | "sh"
            | "bash"
            | "zsh"
            | "ps1"
            | "psm1"
            | "sql"
            | "groovy"
            | "gvy"
            | "v"
            | "zig"
            | "nim"
            | "ml"
            | "mli"
            | "fsproj"
    )
}

fn snapshot_sources(baseline: &CoverageBaseline) -> Result<BTreeMap<PathBuf, Vec<u8>>, String> {
    let repo = Repository::open(&baseline.repo_path).map_err(|e| e.to_string())?;
    let mut options = git2::StatusOptions::new();
    options
        .include_untracked(true)
        .recurse_untracked_dirs(true)
        .include_unmodified(true);
    let statuses = repo
        .statuses(Some(&mut options))
        .map_err(|e| e.to_string())?;
    let mut sources = BTreeMap::new();
    for entry in statuses.iter() {
        let path = PathBuf::from(entry.path().ok_or("Non-UTF8 source path is unsupported")?);
        if !is_source(&path) {
            continue;
        }
        let full = baseline.repo_path.join(&path);
        if !full.exists() {
            continue;
        }
        let canonical = full.canonicalize().map_err(|e| e.to_string())?;
        if !canonical.starts_with(&baseline.repo_path)
            || fs::symlink_metadata(&full)
                .map_err(|e| e.to_string())?
                .file_type()
                .is_symlink()
        {
            return Err(format!(
                "Source escapes worktree or is a symlink: {}",
                path.display()
            ));
        }
        sources.insert(path, fs::read(&full).map_err(|e| e.to_string())?);
    }
    Ok(sources)
}

fn changed_lines(baseline: &CoverageBaseline) -> Result<BTreeMap<PathBuf, BTreeSet<u32>>, String> {
    let repo = Repository::open(&baseline.repo_path).map_err(|e| e.to_string())?;
    let oid = git2::Oid::from_str(&baseline.commit).map_err(|e| e.to_string())?;
    let tree = repo
        .find_commit(oid)
        .and_then(|commit| commit.tree())
        .map_err(|e| format!("Original coverage baseline unavailable: {e}"))?;
    let mut opts = DiffOptions::new();
    opts.context_lines(0)
        .interhunk_lines(0)
        .include_untracked(true)
        .recurse_untracked_dirs(true)
        .show_untracked_content(true);
    let diff = repo
        .diff_tree_to_workdir_with_index(Some(&tree), Some(&mut opts))
        .map_err(|e| e.to_string())?;
    let mut changed: BTreeMap<PathBuf, BTreeSet<u32>> = BTreeMap::new();
    let mut error = None;
    for index in 0..diff.deltas().len() {
        let delta = diff.get_delta(index).ok_or("Missing Git delta")?;
        if delta.status() == git2::Delta::Deleted {
            continue;
        }
        let Some(path) = delta.new_file().path() else {
            continue;
        };
        if !is_source(path) {
            continue;
        }
        let patch = git2::Patch::from_diff(&diff, index).map_err(|e| e.to_string())?;
        let Some(patch) = patch else {
            error = Some(format!(
                "Cannot measure binary or unreadable changed source: {}",
                path.display()
            ));
            break;
        };
        for hunk in 0..patch.num_hunks() {
            let (_, count) = patch.hunk(hunk).map_err(|e| e.to_string())?;
            for index in 0..count {
                let line = patch.line_in_hunk(hunk, index).map_err(|e| e.to_string())?;
                if line.origin() == '+' {
                    if let Some(number) = line.new_lineno() {
                        changed
                            .entry(path.to_path_buf())
                            .or_default()
                            .insert(number);
                    }
                }
            }
        }
    }
    if let Some(error) = error {
        return Err(error);
    }
    Ok(changed)
}

fn map_source(
    name: &str,
    roots: &[String],
    report: &Path,
    baseline: &CoverageBaseline,
    changed: &BTreeMap<PathBuf, BTreeSet<u32>>,
) -> Result<Option<PathBuf>, String> {
    let normalized = name.replace('\\', "/");
    let path = Path::new(&normalized);
    let mut candidates = vec![
        baseline.repo_path.join(path),
        report.parent().unwrap_or(&baseline.repo_path).join(path),
    ];
    for root in roots {
        let root = PathBuf::from(root.replace('\\', "/"));
        candidates.push(baseline.repo_path.join(&root).join(path));
        candidates.push(
            report
                .parent()
                .unwrap_or(&baseline.repo_path)
                .join(root)
                .join(path),
        );
    }
    let mut matches = BTreeSet::new();
    for candidate in candidates {
        if let Ok(canonical) = candidate.canonicalize() {
            if let Ok(relative) = canonical.strip_prefix(&baseline.repo_path) {
                if changed.contains_key(relative) {
                    matches.insert(relative.to_path_buf());
                }
            }
        }
    }
    if matches.len() > 1 {
        return Err(format!("Ambiguous coverage source mapping: {name}"));
    }
    Ok(matches.into_iter().next())
}

fn positive_line(value: &str) -> Result<u32, String> {
    value
        .parse::<u32>()
        .ok()
        .filter(|v| *v > 0)
        .ok_or_else(|| format!("Invalid coverage line number: {value}"))
}
fn hits(value: &str) -> Result<u64, String> {
    value
        .parse()
        .map_err(|_| format!("Invalid coverage hit count: {value}"))
}

pub fn parse_lcov(contents: &str) -> Result<ParsedCoverage, String> {
    let mut result: ParsedCoverage = BTreeMap::new();
    let mut current: Option<String> = None;
    for raw in contents.trim_start_matches('\u{feff}').lines() {
        let line = raw.trim_end_matches('\r');
        if let Some(name) = line.strip_prefix("SF:") {
            if current.is_some() || name.is_empty() {
                return Err("Malformed LCOV source record".into());
            }
            current = Some(name.to_string());
            result.entry(name.to_string()).or_default();
        } else if let Some(value) = line.strip_prefix("DA:") {
            let source = current.as_ref().ok_or("LCOV DA without SF")?;
            let fields: Vec<_> = value.split(',').collect();
            if !(2..=3).contains(&fields.len()) {
                return Err("Malformed LCOV DA record".into());
            }
            let number = positive_line(fields[0])?;
            let count = hits(fields[1])?;
            result
                .get_mut(source)
                .unwrap()
                .entry(number)
                .and_modify(|v| *v = (*v).max(count))
                .or_insert(count);
        } else if line == "end_of_record" {
            if current.take().is_none() {
                return Err("LCOV end_of_record without SF".into());
            }
        }
    }
    if current.is_some() {
        return Err("Truncated LCOV record".into());
    }
    if result.is_empty() {
        return Err("No source records in LCOV report".into());
    }
    Ok(result)
}

#[cfg(test)]
fn parse_cobertura(contents: &str) -> Result<ParsedCoverage, String> {
    parse_cobertura_document(contents).map(|(coverage, _)| coverage)
}

fn parse_cobertura_document(contents: &str) -> Result<(ParsedCoverage, Vec<String>), String> {
    let mut reader = Reader::from_str(contents.trim_start_matches('\u{feff}'));
    reader.config_mut().trim_text(true);
    let mut result: ParsedCoverage = BTreeMap::new();
    let mut roots = Vec::new();
    let mut current = None;
    let mut stack: Vec<String> = Vec::new();
    let mut saw_coverage = false;
    loop {
        let event = reader
            .read_event()
            .map_err(|e| format!("Malformed Cobertura XML: {e}"))?;
        match event {
            Event::Start(ref element) | Event::Empty(ref element) => {
                let name = element.name();
                let tag = name.as_ref();
                let empty = matches!(event, Event::Empty(_));
                if stack.is_empty() {
                    if tag != "coverage" || saw_coverage {
                        return Err("Expected a single Cobertura coverage root".into());
                    }
                    saw_coverage = true;
                }
                let mut attrs = BTreeMap::new();
                for attr in element.attributes() {
                    let attr = attr.map_err(|e| format!("Malformed XML attribute: {e}"))?;
                    let value = attr
                        .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                        .map_err(|e| e.to_string())?
                        .into_owned();
                    attrs.insert(attr.key.as_ref().to_string(), value);
                }
                if tag == "class" {
                    if current.is_some() {
                        return Err("Nested Cobertura classes".into());
                    }
                    let filename = attrs
                        .get("filename")
                        .filter(|s| !s.is_empty())
                        .ok_or("Cobertura class missing filename")?
                        .clone();
                    result.entry(filename.clone()).or_default();
                    if !empty {
                        current = Some(filename);
                    }
                } else if tag == "line" {
                    let source = current.as_ref().ok_or("Cobertura line outside a class")?;
                    let number =
                        positive_line(attrs.get("number").ok_or("Cobertura line missing number")?)?;
                    let count = hits(attrs.get("hits").ok_or("Cobertura line missing hits")?)?;
                    result
                        .get_mut(source)
                        .unwrap()
                        .entry(number)
                        .and_modify(|v| *v = (*v).max(count))
                        .or_insert(count);
                } else if tag == "source" && !empty {
                    let value = reader.read_text(name).map_err(|e| e.to_string())?;
                    roots.push(
                        quick_xml::escape::unescape(&value)
                            .map_err(|e| e.to_string())?
                            .into_owned(),
                    );
                    continue;
                }
                if !empty {
                    stack.push(tag.to_string());
                }
            }
            Event::End(event) => {
                let name = event.name();
                if stack.pop().as_deref() != Some(name.as_ref()) {
                    return Err("Unbalanced Cobertura XML".into());
                }
                if name.as_ref() == "class" {
                    current = None;
                }
            }
            Event::DocType(value) => {
                // Cobertura tools commonly emit the public DTD. quick-xml does not fetch it.
                if value.as_ref().contains('[') {
                    return Err("Internal XML document types are not supported".into());
                }
            }
            Event::Eof => break,
            Event::Text(text) if stack.is_empty() => {
                if !text.as_ref().trim().is_empty() {
                    return Err("Text outside Cobertura root".into());
                }
            }
            _ => {}
        }
    }
    if !saw_coverage || !stack.is_empty() || result.is_empty() {
        return Err("Empty or truncated Cobertura report".into());
    }
    Ok((result, roots))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TestRepo(PathBuf);
    impl TestRepo {
        fn new() -> Self {
            static ID: AtomicU64 = AtomicU64::new(0);
            let root = std::env::current_dir()
                .unwrap()
                .join("target")
                .join(format!(
                    "coverage-test-{}-{}",
                    std::process::id(),
                    ID.fetch_add(1, Ordering::Relaxed)
                ));
            fs::create_dir_all(&root).unwrap();
            let repo = Repository::init(&root).unwrap();
            fs::write(root.join("main.rs"), "fn first() {}\nfn second() {}\n").unwrap();
            let mut index = repo.index().unwrap();
            index.add_path(Path::new("main.rs")).unwrap();
            let tree_id = index.write_tree().unwrap();
            index.write().unwrap();
            let tree = repo.find_tree(tree_id).unwrap();
            let sig = git2::Signature::now("Coverage Test", "coverage@example.invalid").unwrap();
            repo.commit(Some("HEAD"), &sig, &sig, "initial", &tree, &[])
                .unwrap();
            Self(root)
        }
        fn write(&self, path: &str, contents: &str) {
            let full = self.0.join(path);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(full, contents).unwrap();
        }
        fn report(&self, text: &str) -> PathBuf {
            // Ensure fixtures are newer than the captured run on coarse filesystems.
            std::thread::sleep(std::time::Duration::from_millis(25));
            self.write("coverage.info", text);
            self.0.join("coverage.info")
        }
        fn commit(&self) {
            let repo = Repository::open(&self.0).unwrap();
            let mut index = repo.index().unwrap();
            index
                .add_all(["*.rs"], git2::IndexAddOption::DEFAULT, None)
                .unwrap();
            index.write().unwrap();
            let tree_id = index.write_tree().unwrap();
            let tree = repo.find_tree(tree_id).unwrap();
            let parent = repo.head().unwrap().peel_to_commit().unwrap();
            let sig = git2::Signature::now("Coverage Test", "coverage@example.invalid").unwrap();
            repo.commit(Some("HEAD"), &sig, &sig, "later commit", &tree, &[&parent])
                .unwrap();
        }
    }
    impl Drop for TestRepo {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn lcov_uses_executable_counts_and_merges_duplicate_sources() {
        let parsed = parse_lcov("TN:test\r\nSF:src/a.ts\r\nDA:2,0,checksum\r\nDA:3,7\r\nend_of_record\r\nSF:src/a.ts\nDA:2,1\nend_of_record\n").unwrap();
        assert_eq!(parsed["src/a.ts"], BTreeMap::from([(2, 1), (3, 7)]));
        for invalid in [
            "",
            "DA:1,1",
            "SF:a.rs\nDA:0,1\nend_of_record",
            "SF:a.rs\nDA:1,-1\nend_of_record",
            "SF:a.rs\nDA:1,1",
            "SF:a.rs\nDA:1,no\nend_of_record",
        ] {
            assert!(parse_lcov(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn cobertura_xplat_entities_methods_and_sources() {
        let xml = r#"<?xml version="1.0"?><!DOCTYPE coverage SYSTEM "http://cobertura.sourceforge.net/xml/coverage-04.dtd"><coverage><sources><source>/repo/a&amp;b</source></sources><packages><package><classes><class filename="A&amp;B.cs"><methods><method><lines><line number="2" hits="0"/></lines></method></methods><lines><line number="2" hits="3" branch="true" condition-coverage="50% (1/2)"/><line number="4" hits="0"/></lines></class></classes></package></packages></coverage>"#;
        let (parsed, roots) = parse_cobertura_document(xml).unwrap();
        assert_eq!(roots, ["/repo/a&b"]);
        assert_eq!(parsed["A&B.cs"], BTreeMap::from([(2, 3), (4, 0)]));
    }

    #[test]
    fn cobertura_rejects_malformed_and_noncoverage_xml() {
        for xml in [
            "",
            "<test/>",
            "<coverage><class filename='a.rs'><line number='1' hits='1'/>",
            "<coverage><class filename='a.rs'><line number='1'/></class></coverage>",
            "<coverage><class filename='a.rs'><line number='0' hits='1'/></class></coverage>",
            "<!DOCTYPE coverage [<!ENTITY x 'evil'>]><coverage/>",
            "<coverage><class filename='a.rs'/></coverage><coverage/>",
        ] {
            assert!(parse_cobertura(xml).is_err(), "{xml}");
        }
    }

    #[test]
    fn measures_staged_unstaged_and_untracked_against_original_commit() {
        let repo = TestRepo::new();
        // Dirty work at flow start is part of the requested delta.
        repo.write("main.rs", "fn changed() {}\nfn second() {}\n");
        let baseline = capture_baseline(&repo.0).unwrap();
        repo.commit();
        repo.write("main.rs", "fn changed() {}\nfn modified() {}\n");
        repo.write("new file.rs", "fn new_file() {}\n");
        let run = capture_run(&baseline).unwrap();
        assert_eq!(run.changed[Path::new("main.rs")], BTreeSet::from([1, 2]));
        let report = repo.report(
            "SF:main.rs\nDA:1,3\nDA:2,0\nend_of_record\nSF:new file.rs\nDA:1,1\nend_of_record\n",
        );
        let result = measure(&baseline, &run, &[report]).unwrap();
        assert_eq!(
            (result.covered, result.total, result.changed_lines),
            (2, 3, 3)
        );
        assert!((result.percentage.unwrap() - 200.0 / 3.0).abs() < 0.0001);
        assert_eq!(
            result.uncovered,
            [UncoveredFile {
                path: "main.rs".into(),
                lines: vec![2]
            }]
        );
    }

    #[test]
    fn missing_changed_source_report_blocks_even_with_other_full_coverage() {
        let repo = TestRepo::new();
        let baseline = capture_baseline(&repo.0).unwrap();
        repo.write("main.rs", "fn changed() {}\nfn second() {}\n");
        repo.write("new.rs", "fn uncovered() {}\n");
        let run = capture_run(&baseline).unwrap();
        let report = repo.report("SF:main.rs\nDA:1,1\nend_of_record\n");
        assert!(measure(&baseline, &run, &[report])
            .unwrap_err()
            .contains("missing from coverage"));
        assert!(measure(&baseline, &run, &[]).is_err());
    }

    #[test]
    fn stale_reports_and_post_run_edits_are_blocked() {
        let repo = TestRepo::new();
        let baseline = capture_baseline(&repo.0).unwrap();
        repo.write("main.rs", "fn changed() {}\nfn second() {}\n");
        let report = repo.report("SF:main.rs\nDA:1,1\nend_of_record\n");
        std::thread::sleep(std::time::Duration::from_millis(25));
        let run = capture_run(&baseline).unwrap();
        assert!(measure(&baseline, &run, &[report.clone()])
            .unwrap_err()
            .contains("Stale"));
        let report = repo.report("SF:main.rs\nDA:1,1\nend_of_record\n");
        // Same changed line set, but different source contents must still be rejected.
        repo.write("main.rs", "fn other() {}\nfn second() {}\n");
        assert!(measure(&baseline, &run, &[report])
            .unwrap_err()
            .contains("Source changed"));
    }

    #[test]
    fn nonexecutable_delta_is_explicitly_not_a_percentage() {
        let repo = TestRepo::new();
        let baseline = capture_baseline(&repo.0).unwrap();
        repo.write("main.rs", "// comment\nfn first() {}\nfn second() {}\n");
        let run = capture_run(&baseline).unwrap();
        let report = repo.report("SF:main.rs\nDA:2,1\nDA:3,1\nend_of_record\n");
        let result = measure(&baseline, &run, &[report]).unwrap();
        assert_eq!((result.total, result.percentage), (0, None));
    }

    #[test]
    fn source_roots_and_absolute_worktree_paths_map_without_basename_guessing() {
        let repo = TestRepo::new();
        let baseline = capture_baseline(&repo.0).unwrap();
        repo.write("src/foo.rs", "fn foo() {}\n");
        let run = capture_run(&baseline).unwrap();
        let xml = format!("<coverage><sources><source>{}/src</source></sources><packages><class filename='foo.rs'><lines><line number='1' hits='1'/></lines></class></packages></coverage>", baseline.repo_path.display());
        let report = repo.report(&xml);
        assert_eq!(measure(&baseline, &run, &[report]).unwrap().covered, 1);
        let report = repo.report("SF:foo.rs\nDA:1,1\nend_of_record\n");
        assert!(measure(&baseline, &run, &[report]).is_err());
    }

    #[test]
    fn missing_sources_and_out_of_range_lines_block() {
        let repo = TestRepo::new();
        let baseline = capture_baseline(&repo.0).unwrap();
        repo.write("new.rs", "fn new() {}\n");
        let run = capture_run(&baseline).unwrap();
        let report = repo.report("SF:new.rs\nDA:99,1\nend_of_record\n");
        assert!(measure(&baseline, &run, &[report.clone()])
            .unwrap_err()
            .contains("outside source"));
        fs::remove_file(repo.0.join("new.rs")).unwrap();
        assert!(measure(&baseline, &run, &[report]).is_err());
    }

    #[test]
    fn deletion_only_and_non_source_changes_are_not_added_lines() {
        let repo = TestRepo::new();
        let baseline = capture_baseline(&repo.0).unwrap();
        repo.write("main.rs", "fn first() {}\n");
        repo.write("notes.md", "not executable\n");
        let run = capture_run(&baseline).unwrap();
        assert!(run.changed.is_empty());
        let report = repo.report("SF:main.rs\nDA:1,1\nend_of_record\n");
        assert_eq!(
            measure(&baseline, &run, &[report]).unwrap().percentage,
            None
        );
    }

    #[test]
    fn head_changes_and_other_source_mutations_invalidate_measured_run() {
        let repo = TestRepo::new();
        let baseline = capture_baseline(&repo.0).unwrap();
        repo.write("main.rs", "fn changed() {}\nfn second() {}\n");
        repo.commit();
        repo.write("main.rs", "fn changed() {}\nfn second_changed() {}\n");
        let run = capture_run(&baseline).unwrap();
        let report = repo.report("SF:main.rs\nDA:1,1\nDA:2,1\nend_of_record\n");
        repo.commit();
        assert!(measure(&baseline, &run, &[report])
            .unwrap_err()
            .contains("HEAD changed"));

        let run = capture_run(&baseline).unwrap();
        let report = repo.report("SF:main.rs\nDA:1,1\nDA:2,1\nend_of_record\n");
        repo.write("other.rs", "fn introduced_during_run() {}\n");
        assert!(measure(&baseline, &run, &[report]).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn symlink_sources_cannot_redirect_coverage_mapping() {
        let repo = TestRepo::new();
        let baseline = capture_baseline(&repo.0).unwrap();
        std::os::unix::fs::symlink("main.rs", repo.0.join("redirect.rs")).unwrap();
        assert!(capture_run(&baseline).is_err());
    }

    #[test]
    fn separate_reports_merge_execution_without_double_counting() {
        let repo = TestRepo::new();
        let baseline = capture_baseline(&repo.0).unwrap();
        repo.write("main.rs", "fn changed() {}\nfn second() {}\n");
        let run = capture_run(&baseline).unwrap();
        let report = repo.report("SF:main.rs\nDA:1,0\nend_of_record\n");
        repo.write("other.info", "SF:main.rs\nDA:1,2\nend_of_record\n");
        let result = measure(&baseline, &run, &[report, repo.0.join("other.info")]).unwrap();
        assert_eq!((result.covered, result.total), (1, 1));
    }
}
