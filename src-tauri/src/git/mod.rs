use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitStatus {
    pub repo_path: String,
    pub branch: String,
    pub staged: Vec<String>,
    pub modified: Vec<String>,
    pub untracked: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitCommitInfo {
    pub hash: String,
    pub message: String,
    pub author: String,
    pub timestamp: String,
}

#[tauri::command]
pub async fn git_status(repo_path: String) -> Result<GitStatus, String> {
    let output = tokio::process::Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(&repo_path)
        .output()
        .await
        .map_err(|e| format!("Failed to run git: {}", e))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut staged = vec![];
    let mut modified = vec![];
    let mut untracked = vec![];
    for line in stdout.lines() {
        if line.len() < 4 { continue; }
        let index = line.as_bytes()[0] as char;
        let worktree = line.as_bytes()[1] as char;
        let path = line[3..].to_string();
        // Porcelain format: XY path — X is the index (staged) status, Y the worktree status
        if line.starts_with("??") {
            untracked.push(path);
            continue;
        }
        if index != ' ' {
            staged.push(path.clone());
        }
        if worktree != ' ' {
            modified.push(path);
        }
    }
    Ok(GitStatus { repo_path, branch: String::new(), staged, modified, untracked })
}

/// Unstage files (or everything with an empty list).
#[tauri::command]
pub async fn git_unstage(repo_path: String, files: Vec<String>) -> Result<(), String> {
    let mut args: Vec<String> = vec!["reset".to_string(), "HEAD".to_string(), "--".to_string()];
    if files.is_empty() {
        // Unstage everything; keep untracked files as they are
        args.push(":".to_string());
    } else {
        args.extend(files);
    }
    let output = tokio::process::Command::new("git")
        .args(&args)
        .current_dir(&repo_path)
        .output()
        .await
        .map_err(|e| format!("Failed to run git: {}", e))?;
    if !output.status.success() {
        let head = tokio::process::Command::new("git")
            .args(["rev-parse", "--verify", "HEAD"])
            .current_dir(&repo_path).output().await.map_err(|e| e.to_string())?;
        if head.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
        }
        // An unborn branch has no HEAD to reset against. Preserve the requested
        // path selection rather than unstaging unrelated files.
        let fallback = tokio::process::Command::new("git")
            .args(["rm", "--cached", "-r", "--quiet", "--"])
            .args(&args[3..])
            .current_dir(&repo_path)
            .output().await.map_err(|e| e.to_string())?;
        if !fallback.status.success() {
            return Err(String::from_utf8_lossy(&fallback.stderr).trim().to_string());
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffLine {
    /// ' ' context, '+' added, '-' removed
    pub kind: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffHunk {
    pub old_start: i32,
    pub old_lines: i32,
    pub new_start: i32,
    pub new_lines: i32,
    pub header: String,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileDiff {
    pub file: String,
    pub added: usize,
    pub removed: usize,
    pub hunks: Vec<DiffHunk>,
}

/// Working-tree diff vs HEAD, parsed into per-file hunks with line-level detail.
#[tauri::command]
pub async fn git_working_diff(repo_path: String) -> Result<Vec<FileDiff>, String> {
    let output = tokio::process::Command::new("git")
        .args(["diff", "HEAD", "--unified=3", "--no-color"])
        .current_dir(&repo_path)
        .output()
        .await
        .map_err(|e| format!("Failed to run git: {}", e))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(parse_diff(&stdout))
}

fn parse_diff(diff: &str) -> Vec<FileDiff> {
    let mut files: Vec<FileDiff> = vec![];
    let mut current_file: Option<FileDiff> = None;
    let mut current_hunk: Option<DiffHunk> = None;

    let push_hunk = |h: &mut Option<DiffHunk>, f: &mut Option<FileDiff>| {
        if let Some(hunk) = h.take() {
            if let Some(file) = f.as_mut() {
                file.hunks.push(hunk);
            }
        }
    };

    for line in diff.lines() {
        if line.starts_with("diff --git") {
            push_hunk(&mut current_hunk, &mut current_file);
            if let Some(f) = current_file.take() { files.push(f); }
            // Extract the b/ path
            let path = line.split(" b/").nth(1).unwrap_or("").to_string();
            current_file = Some(FileDiff { file: path, added: 0, removed: 0, hunks: vec![] });
        } else if line.starts_with("@@") {
            push_hunk(&mut current_hunk, &mut current_file);
            // @@ -old_start,old_lines +new_start,new_lines @@ header
            let mut parts = line.splitn(3, ' ');
            let _ = parts.next();
            let old_spec = parts.next().unwrap_or("-0,0").trim_start_matches('-');
            let new_spec = parts.next().unwrap_or("+0,0").trim_start_matches('+');
            let header = parts.next().unwrap_or("").trim().to_string();
            let (os, ol) = parse_spec(old_spec);
            let (ns, nl) = parse_spec(new_spec);
            current_hunk = Some(DiffHunk {
                old_start: os, old_lines: ol, new_start: ns, new_lines: nl,
                header, lines: vec![],
            });
        } else if current_hunk.is_some() {
            if line.starts_with('+') {
                if let (Some(h), Some(f)) = (current_hunk.as_mut(), current_file.as_mut()) {
                    h.lines.push(DiffLine { kind: "+".into(), content: line[1..].to_string() });
                    f.added += 1;
                }
            } else if line.starts_with('-') {
                if let (Some(h), Some(f)) = (current_hunk.as_mut(), current_file.as_mut()) {
                    h.lines.push(DiffLine { kind: "-".into(), content: line[1..].to_string() });
                    f.removed += 1;
                }
            } else if line.starts_with(' ') {
                if let Some(h) = current_hunk.as_mut() {
                    h.lines.push(DiffLine { kind: " ".into(), content: line[1..].to_string() });
                }
            }
        }
    }
    push_hunk(&mut current_hunk, &mut current_file);
    if let Some(f) = current_file { files.push(f); }
    files
}

fn parse_spec(spec: &str) -> (i32, i32) {
    let mut it = spec.split(',');
    let start = it.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let count = it.next().and_then(|s| s.parse().ok()).unwrap_or(1);
    (start, count)
}

/// Stage files (or everything with an empty list).
#[tauri::command]
pub async fn git_stage(repo_path: String, files: Vec<String>) -> Result<(), String> {
    // Empty list means "stage everything" — `git add --all` (no pathspec)
    let mut args = vec!["add".to_string()];
    if files.is_empty() {
        args.push("--all".to_string());
    } else {
        args.push("--".to_string());
        args.extend(files);
    }
    let output = tokio::process::Command::new("git")
        .args(&args)
        .current_dir(&repo_path)
        .output()
        .await
        .map_err(|e| format!("Failed to run git: {}", e))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(())
}

/// Commit the staged changes. Validates first: refuses when nothing is staged
/// or the message is empty. Returns the new commit's short hash.
#[tauri::command]
pub async fn git_commit(repo_path: String, message: String) -> Result<String, String> {
    let message = message.trim();
    if message.is_empty() {
        return Err("Commit message cannot be empty".to_string());
    }
    // Validate: there must be something staged
    let staged = tokio::process::Command::new("git")
        .args(["diff", "--cached", "--name-only"])
        .current_dir(&repo_path)
        .output()
        .await
        .map_err(|e| format!("Failed to run git: {}", e))?;
    if !staged.status.success() {
        return Err(String::from_utf8_lossy(&staged.stderr).trim().to_string());
    }
    let staged_files = String::from_utf8_lossy(&staged.stdout);
    if staged_files.trim().is_empty() {
        return Err("Nothing staged to commit".to_string());
    }
    let output = tokio::process::Command::new("git")
        .args(["commit", "-m", message])
        .current_dir(&repo_path)
        .output()
        .await
        .map_err(|e| format!("Failed to run git: {}", e))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    // Return the short hash of the new commit
    let head = tokio::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(&repo_path)
        .output()
        .await
        .map_err(|e| format!("Failed to run git: {}", e))?;
    Ok(String::from_utf8_lossy(&head.stdout).trim().to_string())
}

/// Number of commits on the current branch that have not been pushed to its upstream.
#[tauri::command]
pub async fn git_unpushed_count(repo_path: String) -> Result<usize, String> {
    let output = tokio::process::Command::new("git")
        .args(["rev-list", "--count", "@{upstream}..HEAD"])
        .current_dir(&repo_path)
        .output()
        .await
        .map_err(|e| format!("Failed to run git: {}", e))?;
    if !output.status.success() {
        // No upstream configured — treat every commit as unpushed only if a remote exists,
        // otherwise 0 (nothing to push anywhere).
        let remotes = tokio::process::Command::new("git")
            .args(["remote"])
            .current_dir(&repo_path)
            .output()
            .await
            .map_err(|e| format!("Failed to run git: {}", e))?;
        if !remotes.status.success() || String::from_utf8_lossy(&remotes.stdout).trim().is_empty() {
            return Ok(0);
        }
        let total = tokio::process::Command::new("git")
            .args(["rev-list", "--count", "HEAD"])
            .current_dir(&repo_path)
            .output()
            .await
            .map_err(|e| format!("Failed to run git: {}", e))?;
        if !total.status.success() { return Ok(0); }
        return Ok(String::from_utf8_lossy(&total.stdout).trim().parse().unwrap_or(0));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().parse().unwrap_or(0))
}

/// Push the current branch to origin (setting upstream if missing).
#[tauri::command]
pub async fn git_push(repo_path: String) -> Result<String, String> {
    let output = tokio::process::Command::new("git")
        .args(["push", "--set-upstream", "origin", "HEAD"])
        .current_dir(&repo_path)
        .output()
        .await
        .map_err(|e| format!("Failed to run git: {}", e))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Stash working tree changes. Empty message list uses the default stash message.
#[tauri::command]
pub async fn git_stash(repo_path: String, message: Vec<String>) -> Result<String, String> {
    let mut args = vec!["stash".to_string(), "push".to_string(), "--include-untracked".to_string()];
    if !message.is_empty() {
        args.push("-m".to_string());
        args.push(message.join(" "));
    }
    let output = tokio::process::Command::new("git")
        .args(&args)
        .current_dir(&repo_path)
        .output()
        .await
        .map_err(|e| format!("Failed to run git: {}", e))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    // "No local changes to save" means there was nothing to stash — not an error.
    if stdout.contains("No local changes") {
        return Ok("No local changes to stash".to_string());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Apply (pop) the most recent stash entry, dropping it on success.
#[tauri::command]
pub async fn git_stash_pop(repo_path: String) -> Result<String, String> {
    let output = tokio::process::Command::new("git")
        .args(["stash", "pop"])
        .current_dir(&repo_path)
        .output()
        .await
        .map_err(|e| format!("Failed to run git: {}", e))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        if err.contains("No stash entries") {
            return Err("No stashed changes to apply".to_string());
        }
        return Err(err.trim().to_string());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Undo the last commit but keep its changes staged (soft reset to HEAD~1).
#[tauri::command]
pub async fn git_undo_commit(repo_path: String) -> Result<String, String> {
    // Refuse if there are no commits to undo
    let head = tokio::process::Command::new("git")
        .args(["rev-parse", "--verify", "HEAD"])
        .current_dir(&repo_path)
        .output()
        .await
        .map_err(|e| format!("Failed to run git: {}", e))?;
    if !head.status.success() {
        return Err("No commits to undo".to_string());
    }
    let hash = tokio::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(&repo_path)
        .output()
        .await
        .map_err(|e| format!("Failed to run git: {}", e))?;
    let short = String::from_utf8_lossy(&hash.stdout).trim().to_string();
    let output = tokio::process::Command::new("git")
        .args(["reset", "--soft", "HEAD~1"])
        .current_dir(&repo_path)
        .output()
        .await
        .map_err(|e| format!("Failed to run git: {}", e))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(format!("Undid commit {} — changes kept and staged", short))
}

/// Fold currently staged changes into the previous commit, keeping its message.
#[tauri::command]
pub async fn git_amend(repo_path: String) -> Result<String, String> {
    // Require something staged so amend doesn't silently do nothing useful
    let staged = tokio::process::Command::new("git")
        .args(["diff", "--cached", "--name-only"])
        .current_dir(&repo_path)
        .output()
        .await
        .map_err(|e| format!("Failed to run git: {}", e))?;
    if String::from_utf8_lossy(&staged.stdout).trim().is_empty() {
        return Err("Nothing staged to amend — stage files first".to_string());
    }
    let head = tokio::process::Command::new("git")
        .args(["rev-parse", "--verify", "HEAD"])
        .current_dir(&repo_path)
        .output()
        .await
        .map_err(|e| format!("Failed to run git: {}", e))?;
    if !head.status.success() {
        return Err("No previous commit to amend".to_string());
    }
    let output = tokio::process::Command::new("git")
        .args(["commit", "--amend", "--no-edit"])
        .current_dir(&repo_path)
        .output()
        .await
        .map_err(|e| format!("Failed to run git: {}", e))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    let hash = tokio::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(&repo_path)
        .output()
        .await
        .map_err(|e| format!("Failed to run git: {}", e))?;
    Ok(format!("Amended into {}", String::from_utf8_lossy(&hash.stdout).trim()))
}

/// Pull from origin with rebase instead of merge.
#[tauri::command]
pub async fn git_pull_rebase(repo_path: String, branch: Option<String>, merge: Option<bool>) -> Result<String, String> {
    // With a branch name, pull that specific remote branch into the current one.
    // merge=true uses a merge commit instead of rebase (better for resolving
    // conflicts before opening a PR — matches how feature branches track develop).
    let strategy = if merge.unwrap_or(false) { "--no-rebase" } else { "--rebase" };
    let mut args = vec!["pull".to_string(), strategy.to_string()];
    if let Some(b) = branch.filter(|b| !b.trim().is_empty()) {
        args.push("origin".to_string());
        args.push(b);
    }
    let output = tokio::process::Command::new("git")
        .args(&args)
        .current_dir(&repo_path)
        .output()
        .await
        .map_err(|e| format!("Failed to run git: {}", e))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
        // Conflicts are not a hard failure — report them so the UI can open the resolver.
        if err.contains("CONFLICT") || err.contains("Merge conflict") || err.contains("could not apply") {
            let files = conflicted_files(&repo_path).await.unwrap_or_default();
            return Err(format!("CONFLICTS:{}:{}", files.join(","), err));
        }
        return Err(err);
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(stdout.trim().to_string())
}

/// Files left in a conflicted state (merge or rebase). Empty when clean.
async fn conflicted_files(repo_path: &str) -> Result<Vec<String>, String> {
    let output = tokio::process::Command::new("git")
        .args(["diff", "--name-only", "--diff-filter=U"])
        .current_dir(repo_path)
        .output()
        .await
        .map_err(|e| format!("Failed to run git: {}", e))?;
    if !output.status.success() { return Ok(vec![]); }
    let files = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    Ok(files)
}

/// List conflicted files for the currently open merge/rebase.
#[tauri::command]
pub async fn git_conflicted_files(repo_path: String) -> Result<Vec<String>, String> {
    // A rebase in progress leaves MERGE_HEAD absent but REBASE_HEAD present;
    // either way, unmerged index entries are the source of truth.
    conflicted_files(&repo_path).await
}

/// Read one side of a conflict for a file: "ours" (HEAD/current) or "theirs" (incoming).
#[tauri::command]
pub async fn git_conflict_side(repo_path: String, file: String, side: String) -> Result<String, String> {
    let stage = match side.as_str() {
        "ours" => ":2:",
        "theirs" => ":3:",
        _ => return Err(format!("Unknown conflict side: {}", side)),
    };
    let spec = format!("{}{}", stage, file);
    let output = tokio::process::Command::new("git")
        .args(["show", &spec])
        .current_dir(&repo_path)
        .output()
        .await
        .map_err(|e| format!("Failed to run git: {}", e))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

/// Write resolved content for a conflicted file and stage it (marks conflict resolved).
#[tauri::command]
pub async fn git_resolve_file(repo_path: String, file: String, content: String) -> Result<(), String> {
    use std::io::Write;
    let path = std::path::Path::new(&repo_path).join(&file);
    let mut f = std::fs::File::create(&path)
        .map_err(|e| format!("Failed to write {}: {}", file, e))?;
    f.write_all(content.as_bytes())
        .map_err(|e| format!("Failed to write {}: {}", file, e))?;
    let output = tokio::process::Command::new("git")
        .args(["add", "--", &file])
        .current_dir(&repo_path)
        .output()
        .await
        .map_err(|e| format!("Failed to run git: {}", e))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(())
}

/// Finish the in-progress merge or rebase after all conflicts are resolved.
#[tauri::command]
pub async fn git_continue_merge(repo_path: String) -> Result<String, String> {
    // Detect which operation is in progress so we run the right continue command.
    let rebase_dir = std::path::Path::new(&repo_path).join(".git").join("rebase-merge");
    let rebase_apply = std::path::Path::new(&repo_path).join(".git").join("rebase-apply");
    let args: Vec<&str> = if rebase_dir.exists() || rebase_apply.exists() {
        vec!["rebase", "--continue"]
    } else {
        vec!["merge", "--continue"]
    };
    // merge --continue opens an editor for the message; GIT_EDITOR=true keeps the default.
    let output = tokio::process::Command::new("git")
        .args(&args)
        .current_dir(&repo_path)
        .env("GIT_EDITOR", "true")
        .output()
        .await
        .map_err(|e| format!("Failed to run git: {}", e))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
        // Still unresolved? Report remaining files instead of a raw error.
        if err.contains("CONFLICT") || err.contains("You must edit all merge conflicts") {
            let files = conflicted_files(&repo_path).await.unwrap_or_default();
            return Err(format!("CONFLICTS:{}:{}", files.join(","), err));
        }
        return Err(err);
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Abort the in-progress merge or rebase, returning to the pre-pull state.
#[tauri::command]
pub async fn git_abort_merge(repo_path: String) -> Result<String, String> {
    let rebase_dir = std::path::Path::new(&repo_path).join(".git").join("rebase-merge");
    let rebase_apply = std::path::Path::new(&repo_path).join(".git").join("rebase-apply");
    let args: Vec<&str> = if rebase_dir.exists() || rebase_apply.exists() {
        vec!["rebase", "--abort"]
    } else {
        vec!["merge", "--abort"]
    };
    let output = tokio::process::Command::new("git")
        .args(&args)
        .current_dir(&repo_path)
        .output()
        .await
        .map_err(|e| format!("Failed to run git: {}", e))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(format!("{} aborted", args[0]))
}

#[tauri::command]
pub async fn git_log(repo_path: String, limit: usize) -> Result<Vec<GitCommitInfo>, String> {
    // TODO: Use git2 crate
    let _ = (repo_path, limit);
    Ok(vec![])
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitHubRepo {
    pub name: String,
    pub full_name: String,
    pub description: Option<String>,
    pub language: Option<String>,
    pub private: bool,
    pub updated_at: String,
    pub html_url: String,
    pub ssh_url: String,
}

/// List repositories from the authenticated GitHub account.
/// Uses the GitHub REST API; auth comes from GITHUB_TOKEN env var if set,
/// otherwise falls back to unauthenticated (public repos only).
#[tauri::command]
pub async fn list_github_repos(username: String) -> Result<Vec<GitHubRepo>, String> {
    let url = format!(
        "https://api.github.com/users/{}/repos?per_page=100&sort=updated",
        username
    );
    let mut req = reqwest::Client::new().get(&url)
        .header("User-Agent", "proverb-app")
        .header("Accept", "application/vnd.github+json");
    if let Ok(token) = std::env::var("GITHUB_TOKEN") {
        if !token.is_empty() {
            req = req.bearer_auth(token);
        }
    }
    let resp = req.send().await.map_err(|e| format!("GitHub request failed: {}", e))?;
    if !resp.status().is_success() {
        return Err(format!("GitHub API returned {}", resp.status()));
    }
    let repos: Vec<serde_json::Value> = resp.json().await.map_err(|e| e.to_string())?;
    Ok(repos.iter().map(|r| GitHubRepo {
        name: r["name"].as_str().unwrap_or("").to_string(),
        full_name: r["full_name"].as_str().unwrap_or("").to_string(),
        description: r["description"].as_str().map(|s| s.to_string()),
        language: r["language"].as_str().map(|s| s.to_string()),
        private: r["private"].as_bool().unwrap_or(false),
        updated_at: r["updated_at"].as_str().unwrap_or("").to_string(),
        html_url: r["html_url"].as_str().unwrap_or("").to_string(),
        ssh_url: r["ssh_url"].as_str().unwrap_or("").to_string(),
    }).collect())
}

/// List local branches in a repository.
#[tauri::command]
pub async fn git_branches(repo_path: String) -> Result<Vec<String>, String> {
    let output = tokio::process::Command::new("git")
        .args(["branch", "--list", "--format=%(refname:short)"])
        .current_dir(&repo_path)
        .output()
        .await
        .map_err(|e| format!("Failed to run git: {}", e))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(stdout.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect())
}

/// Get the current branch of a repository.
#[tauri::command]
pub async fn git_current_branch(repo_path: String) -> Result<String, String> {
    let output = tokio::process::Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(&repo_path)
        .output()
        .await
        .map_err(|e| format!("Failed to run git: {}", e))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Checkout a branch in a repository.
#[tauri::command]
pub async fn git_checkout(repo_path: String, branch: String) -> Result<(), String> {
    let output = tokio::process::Command::new("git")
        .args(["checkout", &branch])
        .current_dir(&repo_path)
        .output()
        .await
        .map_err(|e| format!("Failed to run git: {}", e))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(())
}

/// Fetch and list all branches (local + remote) for a local repository.
#[tauri::command]
pub async fn git_fetch_branches(repo_path: String) -> Result<Vec<String>, String> {
    // Best-effort fetch; ignore failures (offline, no remote, etc.)
    let _ = tokio::process::Command::new("git")
        .args(["fetch", "--all", "--prune"])
        .current_dir(&repo_path)
        .output()
        .await;

    let output = tokio::process::Command::new("git")
        .args(["branch", "--list", "--all", "--format=%(refname:short)"])
        .current_dir(&repo_path)
        .output()
        .await
        .map_err(|e| format!("Failed to run git: {}", e))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let all: Vec<String> = stdout
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty() && !l.starts_with("*") && !l.contains("->"))
        .collect();

    // VS Code-style: show local branches only. Remote-only branches are
    // surfaced separately via git_list_remote_branches for the "new branch
    // from..." flow.
    let local: Vec<String> = all
        .iter()
        .filter(|b| !b.starts_with("origin/") && !b.starts_with("remotes/"))
        .cloned()
        .collect();
    let mut branches = local;
    if let Ok(head) = tokio::process::Command::new("git")
        .args(["branch", "--show-current"])
        .current_dir(&repo_path)
        .output()
        .await
    {
        if head.status.success() {
            let cur = String::from_utf8_lossy(&head.stdout).trim().to_string();
            if !cur.is_empty() && !branches.contains(&cur) {
                branches.push(cur);
            }
        }
    }
    branches.sort();
    branches.dedup();
    Ok(branches)
}

/// List remote-tracking branches (origin/*) for the "create branch from..." flow.
#[tauri::command]
pub async fn git_list_remote_branches(repo_path: String) -> Result<Vec<String>, String> {
    let output = tokio::process::Command::new("git")
        .args(["branch", "--remotes", "--format=%(refname:short)"])
        .current_dir(&repo_path)
        .output()
        .await
        .map_err(|e| format!("Failed to run git: {}", e))?;
    if !output.status.success() {
        return Ok(vec![]);
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut branches: Vec<String> = stdout
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty() && !l.contains("->"))
        .collect();
    branches.sort();
    branches.dedup();
    Ok(branches)
}

/// Create a new branch and check it out, optionally based on another branch
/// (local or remote, e.g. "origin/main"). When base is None, branches off HEAD.
#[tauri::command]
pub async fn git_create_branch(repo_path: String, branch: String, base: Option<String>) -> Result<(), String> {
    let mut args: Vec<String> = vec!["checkout".to_string(), "-b".to_string(), branch.clone()];
    if let Some(base) = base.filter(|b| !b.trim().is_empty()) {
        args.push(base);
    }
    let output = tokio::process::Command::new("git")
        .args(&args)
        .current_dir(&repo_path)
        .output()
        .await
        .map_err(|e| format!("Failed to run git: {}", e))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(())
}

/// List subdirectories of a path (used to find local git repos).
/// The user's home directory, for resolving default locations like ~/Repos.
#[tauri::command]
pub async fn get_home_dir() -> Result<String, String> {
    dirs::home_dir()
        .map(|p| p.to_string_lossy().to_string())
        .ok_or_else(|| "Cannot determine the home directory".to_string())
}

#[tauri::command]
pub async fn list_subdirectories(path: String) -> Result<Vec<String>, String> {
    let mut dirs = Vec::new();
    let mut entries = tokio::fs::read_dir(&path)
        .await
        .map_err(|e| format!("Failed to read {}: {}", path, e))?;
    while let Some(entry) = entries.next_entry().await.map_err(|e| e.to_string())? {
        let ft = entry.file_type().await.map_err(|e| e.to_string())?;
        if ft.is_dir() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.starts_with('.') {
                dirs.push(entry.path().to_string_lossy().to_string());
            }
        }
    }
    dirs.sort();
    Ok(dirs)
}

/// Clone a repository (by SSH URL) into the local repos directory.
#[tauri::command]
pub async fn git_clone_repo(ssh_url: String, dest_dir: String) -> Result<String, String> {
    let output = tokio::process::Command::new("git")
        .args(["clone", &ssh_url, &dest_dir])
        .output()
        .await
        .map_err(|e| format!("Failed to run git clone: {}", e))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(dest_dir)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitGraphCommit {
    pub hash: String,
    pub short_hash: String,
    pub message: String,
    pub author: String,
    pub timestamp: String,
    pub is_merge: bool,
    pub parents: Vec<String>,
    /// Branch labels pointing at this commit (local + remote, e.g. "main", "origin/dev")
    pub refs: Vec<String>,
    /// Column position in the ASCII graph (for tree rendering)
    pub graph_col: usize,
}

/// Commit history with graph metadata for the current branch, including
/// commits reachable from merged branches.
#[tauri::command]
pub async fn git_graph_log(repo_path: String, limit: usize) -> Result<Vec<GitGraphCommit>, String> {
    // %H hash, %h short, %P parents, %s subject, %an author, %at timestamp, %D refs
    let output = tokio::process::Command::new("git")
        .args([
            "log",
            "--all",
            &format!("-n{}", limit),
            "--pretty=format:%H\x1f%h\x1f%P\x1f%s\x1f%an\x1f%at\x1f%D",
        ])
        .current_dir(&repo_path)
        .output()
        .await
        .map_err(|e| format!("Failed to run git log: {}", e))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    let stdout = String::from_utf8_lossy(&output.stdout);

    let mut commits: Vec<GitGraphCommit> = Vec::new();
    // Track column occupancy for a simple graph: each column holds the hash
    // of the commit that "passes through" it.
    let mut columns: Vec<Option<String>> = Vec::new();

    for line in stdout.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split('\x1f').collect();
        if fields.len() < 7 {
            continue;
        }
        let hash = fields[0].to_string();
        let parents: Vec<String> = fields[2]
            .split_whitespace()
            .map(|s| s.to_string())
            .collect();
        let refs: Vec<String> = fields[6]
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .flat_map(|s| {
                // %D entries look like "HEAD -> main", "origin/dev", "tag: v1.0"
                if let Some(rest) = s.strip_prefix("HEAD -> ") {
                    vec![rest.to_string()]
                } else if let Some(tag) = s.strip_prefix("tag: ") {
                    vec![tag.to_string()]
                } else {
                    vec![s]
                }
            })
            .collect();

        // Assign graph column: find a free column for the first parent,
        // reuse the column if this commit continues an existing line.
        let col;
        if let Some(pos) = columns.iter().position(|c| c.as_deref() == Some(hash.as_str())) {
            col = pos;
        } else {
            // Prefer continuing a column whose tip is one of our parents
            if let Some(pos) = columns.iter().position(|c| {
                c.as_deref().map(|tip| parents.contains(&tip.to_string())).unwrap_or(false)
            }) {
                col = pos;
            } else {
                col = columns.len();
            }
            while columns.len() <= col {
                columns.push(None);
            }
        }
        columns[col] = Some(hash.clone());

        // After processing, columns not continued by any parent get cleared
        // (their line ended here) unless reused later — simple heuristic:
        // clear columns whose tip is not a parent of this commit and != this commit.
        columns.retain(|c| {
            match c {
                Some(tip) => tip == &hash || parents.contains(tip),
                None => true,
            }
        });

        commits.push(GitGraphCommit {
            short_hash: fields[1].to_string(),
            message: fields[3].to_string(),
            author: fields[4].to_string(),
            timestamp: fields[5].to_string(),
            is_merge: parents.len() > 1,
            hash,
            parents,
            refs,
            graph_col: col,
        });
    }
    Ok(commits)
}

/// Delete a branch — local and/or remote.
/// `remote` deletes origin/<branch>; `local` deletes the local branch
/// (forced, since unmerged branches are a valid delete case here).
#[tauri::command]
pub async fn git_delete_branch(
    repo_path: String,
    branch: String,
    local: bool,
    remote: bool,
) -> Result<(), String> {
    if remote {
        let output = tokio::process::Command::new("git")
            .args(["push", "origin", "--delete", &branch])
            .current_dir(&repo_path)
            .output()
            .await
            .map_err(|e| format!("Failed to run git push: {}", e))?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
        }
    }
    if local {
        let output = tokio::process::Command::new("git")
            .args(["branch", "-D", &branch])
            .current_dir(&repo_path)
            .output()
            .await
            .map_err(|e| format!("Failed to run git branch: {}", e))?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn unstage_respects_selection_on_an_unborn_branch() {
        let path = std::env::temp_dir().join(format!("proverb-git-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        let repo = git2::Repository::init(&path).unwrap();
        for name in ["a.txt", "b.txt"] { std::fs::write(path.join(name), name).unwrap(); }
        let mut index = repo.index().unwrap();
        index.add_path(std::path::Path::new("a.txt")).unwrap();
        index.add_path(std::path::Path::new("b.txt")).unwrap();
        index.write().unwrap();
        git_unstage(path.to_string_lossy().into(), vec!["a.txt".into()]).await.unwrap();
        index.read(true).unwrap();
        assert!(index.get_path(std::path::Path::new("a.txt"), 0).is_none());
        assert!(index.get_path(std::path::Path::new("b.txt"), 0).is_some());
        git_unstage(path.to_string_lossy().into(), vec![]).await.unwrap();
        index.read(true).unwrap();
        assert!(index.is_empty());
        drop(index); drop(repo);
        std::fs::remove_dir_all(path).unwrap();
    }
}
